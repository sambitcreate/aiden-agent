import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import {
  ChatCreateReconciliationRequiredError,
  ChatStoreError,
  createChatStore,
} from "./chat-store-core.js";
import type { GenerationTimeline } from "../../renderer/shared/generation-timeline.js";
import type { SubagentMessageReferenceV1 } from "../../renderer/shared/subagent-runs.js";
import { chatForRenderer, projectVisibleChatMessage } from "./visible-chat-projection.js";
import { ChatForkError } from "./chat-fork-error.js";
import { projectAidenChatExport } from "./chat-export.js";
import {
  buildChatRenamePrompt,
  buildChatTitlePrompt,
  deriveChatTitleSeed,
} from "./chat-title-policy.js";
import {
  GRABBED_ELEMENT_SCHEMA_VERSION,
  grabbedElementThumbnailId,
  type GrabbedElementContextV1,
} from "../../renderer/shared/browser-element-grab.js";
import { captureAnalyticsEvents } from "./analytics/test-support.js";
import { createFirstMessageCommitter } from "./chat-first-message-commit.js";
import { parseChatFirstMessage } from "../handlers/chat-first-message-params.js";
import { ChatTurnAdmission } from "./chat-turn-admission.js";
import {
  WorkspaceOperationRegistry,
  admitOwnedWorkspaceOperation,
} from "./workspace-operation-registry.js";
import { generationModelMeta } from "./chat-model-selection-meta.js";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";

async function testStore(t: test.TestContext) {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-store-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  return createChatStore(async () => directory);
}

test("seeds only the first user message and preserves a manual rename", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({ workspaceId: "workspace" });
  const seeded = await store.appendMessage(
    chat.id,
    { role: "user", content: "Investigate reconnect failures after restart" },
    { autoTitle: true, providerId: "openai", model: "gpt-test" },
  );
  assert.equal(seeded.title, "Investigate reconnect failures after restart");

  await store.rename(chat.id, "Keep my title");
  const replaced = await store.replaceAutoTitle(
    chat.id,
    seeded.title,
    "Reconnect failure investigation",
  );
  assert.equal(replaced, null);
  assert.equal((await store.get(chat.id))?.title, "Keep my title");
});

test("index observers see each committed summary change and stop after unsubscribing", async (t) => {
  const store = await testStore(t);
  const observed: Promise<string[]>[] = [];
  const unsubscribe = store.onIndexChanged(() => {
    observed.push(store.listSummaryMetadata().then((chats) => chats.map((chat) => chat.title)));
  });

  const chat = await store.create({});
  await store.rename(chat.id, "Remote feed title");
  const afterRename = observed.length;
  assert.ok(afterRename >= 2, "create and rename each notify");
  assert.deepEqual(await observed[afterRename - 1], ["Remote feed title"]);

  await store.remove(chat.id);
  assert.ok(observed.length > afterRename, "delete notifies");
  assert.deepEqual(await observed[observed.length - 1], []);

  unsubscribe();
  const beforeQuiet = observed.length;
  await store.create({});
  assert.equal(observed.length, beforeQuiet);
});

test("a rename, a replaced title, an auto-title and the first-message seed each tell title listeners once, after the write", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({ workspaceId: "workspace" });
  const seen: Promise<string | undefined>[] = [];
  store.onTitleChanged((chatId) => {
    assert.equal(chatId, chat.id);
    seen.push(store.getMeta(chatId).then((meta) => meta?.title));
  });

  const seeded = await store.appendMessage(
    chat.id,
    { role: "user", content: "Sketch the pricing table" },
    { autoTitle: true },
  );
  assert.equal(seen.length, 1);
  assert.equal(await seen[0], "Sketch the pricing table");

  await store.replaceAutoTitle(chat.id, seeded.title, "Pricing table");
  assert.equal(seen.length, 2);
  assert.equal(await seen[1], "Pricing table");

  await store.replaceTitleIfUnchanged(chat.id, "Pricing table", "Pricing table sketch");
  assert.equal(seen.length, 3);
  assert.equal(await seen[2], "Pricing table sketch");

  await store.rename(chat.id, "Plans page");
  assert.equal(seen.length, 4);
  assert.equal(await seen[3], "Plans page");

  // A later message seeds nothing, so nobody is told.
  await store.appendMessage(
    chat.id,
    { role: "user", content: "And a footer" },
    { autoTitle: true },
  );
  assert.equal(seen.length, 4);
});

test("title listeners hear only committed titles, and can write the chat from inside the listener", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({ workspaceId: "workspace" });
  let told = 0;
  const nested: Promise<unknown>[] = [];
  store.onTitleChanged((chatId) => {
    told += 1;
    // A write that takes the chat's lock: it completes because the listener runs after the lock is released.
    if (told === 1) nested.push(store.rename(chatId, "Renamed from the listener"));
  });

  // The renderer document goes away while the seeded title is being written: the write fails.
  let checks = 0;
  await assert.rejects(
    store.appendMessage(
      chat.id,
      { role: "user", content: "Sketch the pricing table" },
      { autoTitle: true, isCurrent: () => ++checks === 1 },
    ),
  );
  assert.equal(told, 0, "a failed write tells no one");

  await store.appendMessage(
    chat.id,
    { role: "user", content: "Sketch the pricing table" },
    { autoTitle: true },
  );
  assert.equal(told, 1);
  await Promise.all(nested);
  assert.equal((await store.getMeta(chat.id))?.title, "Renamed from the listener");
  assert.equal(told, 2, "the listener's own rename is heard too");
});

test("a rename that changes nothing tells no one", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({});
  await store.rename(chat.id, "Same");
  let told = 0;
  const unsubscribe = store.onTitleChanged(() => {
    told += 1;
  });
  await store.rename(chat.id, "Same");
  await store.rename(chat.id, "   ");
  assert.equal(await store.replaceTitleIfUnchanged(chat.id, "Other", "New"), null);
  assert.equal(await store.replaceAutoTitle(chat.id, "Other", "New"), null);
  assert.equal(told, 0);

  unsubscribe();
  await store.rename(chat.id, "Changed");
  assert.equal(told, 0);
});

test("a title listener that throws does not fail the rename", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({});
  let later = 0;
  store.onTitleChanged(() => {
    throw new Error("listener failed");
  });
  store.onTitleChanged(() => {
    later += 1;
  });
  const renamed = await store.rename(chat.id, "Still renamed");
  assert.equal(renamed.title, "Still renamed");
  assert.equal(later, 1);
});

test("serializes assistant persistence with a background title update", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({});
  const seeded = await store.appendMessage(
    chat.id,
    { role: "user", content: "Improve the title flow" },
    { autoTitle: true },
  );

  await Promise.all([
    store.appendMessage(chat.id, {
      role: "assistant",
      content: "I can help with that.",
    }),
    store.replaceAutoTitle(chat.id, seeded.title, "Improve Chat Title Flow"),
  ]);

  const updated = await store.get(chat.id);
  assert.equal(updated?.title, "Improve Chat Title Flow");
  assert.deepEqual(
    updated?.messages.map((message) => message.role),
    ["user", "assistant"],
  );
});

test("Bot model authority changes durably without changing history or activity time", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-bot-model-store-");
  const first = createChatStore(async () => directory);
  const chat = await first.create({
    botId: "bot:model-owner",
    providerId: "provider:old",
    model: "model:old",
  });
  await first.appendMessage(chat.id, { role: "assistant", content: "Welcome" });
  const before = await first.appendMessage(chat.id, {
    role: "user",
    content: "Keep this conversation",
  });

  const changed = await first.setBotModelSelection(
    chat.id,
    "provider:new",
    "model:new",
    (current) => assert.equal(current.botId, "bot:model-owner"),
  );
  assert.equal(changed.updatedAt, before.updatedAt);
  assert.deepEqual(changed.messages, before.messages);

  const restarted = createChatStore(async () => directory);
  const restored = await restarted.get(chat.id);
  assert.equal(restored?.providerId, "provider:new");
  assert.equal(restored?.model, "model:new");
  assert.deepEqual(restored?.messages, before.messages);
});

test("persists canonical Pi assistant provenance across restart without crossing the visible-copy boundary", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-pi-provenance-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const first = createChatStore(async () => directory);
  const chat = await first.create({ providerId: "google", model: "new-model" });
  await first.appendMessage(chat.id, {
    role: "user",
    content: "Remember provider history",
  });
  const saved = await first.appendMessage(chat.id, {
    role: "assistant",
    content: "Historical answer",
    model: "claude-old",
    reasoning: "Historical reasoning",
    pi: {
      role: "assistant",
      content: [
        { type: "thinking", thinking: "Historical reasoning" },
        { type: "text", text: "Historical answer" },
      ],
      api: "anthropic-messages",
      provider: "anthropic",
      model: "claude-old",
      responseId: "response-old",
      usage: {
        input: 8,
        output: 4,
        cacheRead: 1,
        cacheWrite: 2,
        cacheWrite1h: 1,
        totalTokens: 15,
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
      },
      stopReason: "stop",
      timestamp: 20,
    },
  });
  const assistantId = saved.messages[saved.messages.length - 1]!.id;

  const restarted = createChatStore(async () => directory);
  const restored = await restarted.get(chat.id);
  assert.equal(restored?.messages[1]?.pi?.provider, "anthropic");
  assert.equal(restored?.messages[1]?.pi?.api, "anthropic-messages");
  assert.equal(restored?.messages[1]?.pi?.responseId, "response-old");
  const copied = await restarted.copyVisibleHistory({
    sourceChatId: chat.id,
    throughAssistantMessageId: assistantId,
  });
  assert.equal(copied.messages[1]?.pi, undefined);
  assert.equal(copied.messages[1]?.reasoning, undefined);
});

test("canonicalizes privacy-safe provider failure metadata across restart and IPC projection", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-provider-failure-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const first = createChatStore(async () => directory);
  const chat = await first.create({});
  const privateCanary = "PRIVATE_PROVIDER_FAILURE_b830";
  await first.appendMessage(chat.id, {
    role: "assistant",
    content: "Saved partial",
    providerFailure: {
      version: 1,
      category: "network",
      attempts: 2,
      retryExhausted: true,
      rawError: privateCanary,
    } as never,
  });

  const restarted = createChatStore(async () => directory);
  const restored = await restarted.get(chat.id);
  assert.deepEqual(restored?.messages[0]?.providerFailure, {
    version: 1,
    category: "network",
    attempts: 2,
    retryExhausted: true,
  });
  const projected = chatForRenderer(restored);
  assert.doesNotMatch(JSON.stringify(projected), new RegExp(privateCanary, "u"));
  assert.deepEqual(projected?.messages[0]?.providerFailure, {
    version: 1,
    category: "network",
    attempts: 2,
    retryExhausted: true,
  });
  const injected = chatForRenderer({
    ...restored!,
    messages: [
      {
        ...restored!.messages[0]!,
        providerFailure: {
          ...restored!.messages[0]!.providerFailure!,
          rawError: privateCanary,
        } as never,
      },
    ],
  });
  assert.doesNotMatch(JSON.stringify(injected), new RegExp(privateCanary, "u"));
});

test("migrates legacy provider errors to closed metadata and scrubs the chat payload", async (t) => {
  const directory = await fs.mkdtemp(
    path.join(os.tmpdir(), "aiden-chat-provider-failure-migration-"),
  );
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const first = createChatStore(async () => directory);
  const chat = await first.create({});
  await first.appendMessage(chat.id, {
    role: "assistant",
    content: "Saved partial",
    pi: {
      role: "assistant",
      content: [{ type: "text", text: "Saved partial" }],
      api: "anthropic-messages",
      provider: "anthropic",
      model: "claude",
      usage: {
        input: 1,
        output: 1,
        cacheRead: 0,
        cacheWrite: 0,
        totalTokens: 2,
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
      },
      stopReason: "error",
      timestamp: 10,
    },
  });
  const privateCanary = "PRIVATE_LEGACY_PROVIDER_ERROR_a41d";
  const payloadPath = path.join(directory, `${chat.id}.json`);
  const legacy = JSON.parse(await fs.readFile(payloadPath, "utf8")) as {
    summaryRevision?: string;
    messages: Array<Record<string, unknown>>;
  };
  const beforeMigrationRevision = legacy.summaryRevision;
  assert.match(beforeMigrationRevision ?? "", /^rev_[A-Za-z0-9_-]{43}$/u);
  const legacyPi = legacy.messages[0]?.pi as Record<string, unknown>;
  legacyPi.errorMessage = `socket connection was closed ${privateCanary}`;
  legacyPi.diagnostics = { privateCanary };
  delete legacy.messages[0]?.providerFailure;
  await fs.writeFile(payloadPath, JSON.stringify(legacy), "utf8");

  const restarted = createChatStore(async () => directory);
  const restored = await restarted.get(chat.id);
  assert.deepEqual(restored?.messages[0]?.providerFailure, {
    version: 1,
    category: "network",
    attempts: 0,
    retryExhausted: false,
  });
  assert.doesNotMatch(JSON.stringify(restored), new RegExp(privateCanary, "u"));
  // The read-time projected-field migration rotates the revision like any write.
  assert.notEqual(restored?.summaryRevision, beforeMigrationRevision);
  assert.equal(
    (await restarted.listSummaryMetadata()).find((meta) => meta.id === chat.id)?.summaryRevision,
    restored?.summaryRevision,
  );

  const migratedBytes = await fs.readFile(payloadPath, "utf8");
  assert.doesNotMatch(migratedBytes, new RegExp(privateCanary, "u"));
  const migrated = JSON.parse(migratedBytes) as {
    summaryRevision?: string;
    messages: Array<Record<string, unknown>>;
  };
  assert.equal(migrated.summaryRevision, restored?.summaryRevision);
  assert.deepEqual(migrated.messages[0]?.providerFailure, {
    version: 1,
    category: "network",
    attempts: 0,
    retryExhausted: false,
  });
  assert.equal(
    Object.prototype.hasOwnProperty.call(migrated.messages[0]?.pi, "errorMessage"),
    false,
  );
  assert.equal(
    Object.prototype.hasOwnProperty.call(migrated.messages[0]?.pi, "diagnostics"),
    false,
  );
});

test("chat payload writes are atomic when staged-file sync fails", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-sync-failure-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  let rejectPayloadSync = false;
  const store = createChatStore(async () => directory, undefined, {
    syncFile: async (target) => {
      if (rejectPayloadSync && target.endsWith(".chat-write.tmp")) {
        throw new Error("injected payload sync failure");
      }
    },
    syncDirectory: async () => undefined,
  });
  const chat = await store.create({ title: "Atomic payload" });
  const payload = path.join(directory, `${chat.id}.json`);
  const before = await fs.readFile(payload, "utf-8");

  rejectPayloadSync = true;
  await assert.rejects(
    store.appendMessage(chat.id, {
      role: "assistant",
      content: "must not install",
    }),
    /injected payload sync failure/u,
  );
  rejectPayloadSync = false;

  assert.equal(await fs.readFile(payload, "utf-8"), before);
  assert.equal((await store.get(chat.id))?.messages.length, 0);
  assert.equal(
    (await fs.readdir(directory)).some((entry) => entry.endsWith(".chat-write.tmp")),
    false,
  );
});

test("post-rename directory sync failure never publishes a partial chat or advances the index", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-dir-sync-failure-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  let rejectDirectorySyncAt: number | undefined;
  let directorySyncs = 0;
  const store = createChatStore(async () => directory, undefined, {
    syncFile: async () => undefined,
    syncDirectory: async () => {
      directorySyncs += 1;
      if (directorySyncs === rejectDirectorySyncAt) {
        throw new Error("injected directory sync failure");
      }
    },
  });
  const chat = await store.create({ title: "Durable assistant reference" });
  const indexBefore = await fs.readFile(path.join(directory, "index.json"), "utf-8");

  // The intent creation has its own durability barrier. Fail the following
  // payload-rename barrier so the installed payload must be reconciled.
  rejectDirectorySyncAt = directorySyncs + 2;
  await assert.rejects(
    store.appendMessage(chat.id, {
      role: "assistant",
      content: "whole message",
      subagents: {
        version: 1,
        generationId: "generation-durable",
        runIds: ["run-durable"],
        total: 1,
        completed: 1,
        failed: 0,
        timedOut: 0,
        interrupted: 0,
      },
    }),
    /injected directory sync failure/u,
  );
  rejectDirectorySyncAt = undefined;

  const installed = JSON.parse(
    await fs.readFile(path.join(directory, `${chat.id}.json`), "utf-8"),
  ) as {
    messages: Array<{ content: string; subagents?: { runIds: string[] } }>;
  };
  assert.equal(installed.messages.length, 1);
  assert.equal(installed.messages[0]?.content, "whole message");
  assert.deepEqual(installed.messages[0]?.subagents?.runIds, ["run-durable"]);
  assert.equal(await fs.readFile(path.join(directory, "index.json"), "utf-8"), indexBefore);
  assert.equal(
    (await fs.readdir(directory)).some((entry) => entry.endsWith(".chat-write.tmp")),
    false,
  );
  const syncsBeforeRetry = directorySyncs;
  assert.equal((await store.get(chat.id))?.messages[0]?.content, "whole message");
  assert.ok(directorySyncs > syncsBeforeRetry);
});

test("a directory-sync failure while creating the transaction marker does not wedge later writes to that chat", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-marker-sync-failure-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  let failNextDirectorySync = false;
  const store = createChatStore(async () => directory, undefined, {
    syncFile: async () => undefined,
    syncDirectory: async () => {
      if (failNextDirectorySync) {
        failNextDirectorySync = false;
        throw new Error("injected marker sync failure");
      }
    },
  });
  const chat = await store.create({ title: "Marker barrier" });
  const marker = path.join(directory, `.chat-transaction.${chat.id}.pending`);

  // The marker barrier is the first directory sync of an append: the payload
  // rename and index write only follow once the marker is durable.
  failNextDirectorySync = true;
  await assert.rejects(
    store.appendMessage(chat.id, { role: "user", content: "lost" }),
    /injected marker sync failure/u,
  );
  await fs.access(marker);

  await store.appendMessage(chat.id, { role: "user", content: "retry" });
  await assert.rejects(fs.access(marker), { code: "ENOENT" });
  assert.deepEqual(
    (await store.get(chat.id))?.messages.map((message) => message.content),
    ["retry"],
  );
  await store.rename(chat.id, "Renamed after retry");
  const reopened = createChatStore(async () => directory, undefined, {
    syncFile: async () => undefined,
    syncDirectory: async () => undefined,
  });
  const persisted = await reopened.get(chat.id);
  assert.equal(persisted?.title, "Renamed after retry");
  assert.equal(persisted?.messages.length, 1);
});

test("a stale transaction marker found by an initialized store is reconciled on the next write", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-stale-marker-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory, undefined, {
    syncFile: async () => undefined,
    syncDirectory: async () => undefined,
  });
  const chat = await store.create({ title: "Stale marker" });
  const marker = path.join(directory, `.chat-transaction.${chat.id}.pending`);
  // A marker left behind outside this store's own write path (for example by
  // a crashed sibling process) must not block the chat for the store lifetime.
  await fs.writeFile(marker, "1\n");

  await assert.rejects(
    store.appendMessage(chat.id, { role: "user", content: "blocked" }),
    (error: NodeJS.ErrnoException) => error.code === "EEXIST",
  );
  await store.appendMessage(chat.id, { role: "user", content: "admitted" });
  await assert.rejects(fs.access(marker), { code: "ENOENT" });
  assert.deepEqual(
    (await store.get(chat.id))?.messages.map((message) => message.content),
    ["admitted"],
  );
});

test("chat payloads use owner-only mode and leave no staging files", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-payload-mode-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);
  const chat = await store.create({ title: "Private payload" });
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "persisted",
  });

  assert.equal((await fs.stat(path.join(directory, `${chat.id}.json`))).mode & 0o777, 0o600);
  assert.equal(
    (await fs.readdir(directory)).some((entry) => entry.endsWith(".chat-write.tmp")),
    false,
  );
});

test("create reconciles a newly installed payload after a transient index installation failure", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-create-recovery-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  let remainingIndexFailures = 1;
  const interrupted = createChatStore(async () => directory, undefined, {
    syncDirectory: async () => undefined,
    syncFile: async (target) => {
      if (remainingIndexFailures > 0 && target.endsWith(".index-write.tmp")) {
        remainingIndexFailures -= 1;
        throw new Error("injected index installation failure");
      }
    },
  });
  const created = await interrupted.create({ title: "Recovered create" });
  const listed = await interrupted.list();
  assert.equal(listed.length, 1);
  assert.equal(listed[0]?.id, created.id);
  assert.equal(listed[0]?.title, "Recovered create");
  assert.equal(
    (await fs.readdir(directory)).some((entry) => entry.endsWith(".pending")),
    false,
  );
});

test("create reconciles a payload installed before a transient directory-sync failure", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-create-payload-recovery-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  let directorySyncs = 0;
  let rejectAt = 2;
  const store = createChatStore(async () => directory, undefined, {
    syncFile: async () => undefined,
    syncDirectory: async () => {
      directorySyncs += 1;
      if (directorySyncs === rejectAt) {
        rejectAt = -1;
        throw new Error("injected payload directory sync failure");
      }
    },
  });

  const created = await store.create({ title: "Recovered payload create" });
  assert.equal((await store.get(created.id))?.id, created.id);
  assert.equal((await store.list())[0]?.id, created.id);
  assert.equal(
    (await fs.readdir(directory)).some((entry) => entry.endsWith(".pending")),
    false,
  );
});

test("create reports a private reconciliation error when installed metadata cannot be repaired", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-create-indeterminate-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory, undefined, {
    syncDirectory: async () => undefined,
    syncFile: async (target) => {
      if (target.endsWith(".index-write.tmp")) {
        throw new Error("persistent index installation failure");
      }
    },
  });

  await assert.rejects(
    store.create({ title: "Indeterminate create" }),
    (error: unknown) => error instanceof ChatCreateReconciliationRequiredError,
  );
  assert.equal(
    (await fs.readdir(directory)).some((entry) => entry.endsWith(".pending")),
    true,
  );
});

test("transaction intent reconciles title metadata after payload commit", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-title-recovery-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  let failIndexSync = false;
  const interrupted = createChatStore(async () => directory, undefined, {
    syncDirectory: async () => undefined,
    syncFile: async (target) => {
      if (failIndexSync && target.endsWith(".index-write.tmp")) {
        throw new Error("injected title index failure");
      }
    },
  });
  const chat = await interrupted.create({ title: "Before rename" });
  failIndexSync = true;
  await assert.rejects(
    interrupted.rename(chat.id, "After rename"),
    /injected title index failure/u,
  );

  const restarted = createChatStore(async () => directory);
  const listed = await restarted.list();
  assert.equal(listed.find((entry) => entry.id === chat.id)?.title, "After rename");
  assert.equal((await restarted.get(chat.id))?.title, "After rename");
});

test("transaction intent preserves assistant subagent references and index time", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-reference-recovery-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  let failIndexSync = false;
  const interrupted = createChatStore(async () => directory, undefined, {
    syncDirectory: async () => undefined,
    syncFile: async (target) => {
      if (failIndexSync && target.endsWith(".index-write.tmp")) {
        throw new Error("injected reference index failure");
      }
    },
  });
  const chat = await interrupted.create({ title: "Reference recovery" });
  const subagents: SubagentMessageReferenceV1 = {
    version: 1,
    generationId: "generation-recovery",
    runIds: ["run-recovery"],
    total: 1,
    completed: 1,
    failed: 0,
    timedOut: 0,
    interrupted: 0,
  };
  failIndexSync = true;
  await assert.rejects(
    interrupted.appendMessage(chat.id, {
      role: "assistant",
      content: "Recovered assistant",
      subagents,
    }),
    /injected reference index failure/u,
  );

  const restarted = createChatStore(async () => directory);
  const persisted = await restarted.get(chat.id);
  const listed = await restarted.list();
  assert.deepEqual(persisted?.messages[0]?.subagents, subagents);
  assert.equal(listed.find((entry) => entry.id === chat.id)?.updatedAt, persisted?.updatedAt);
  assert.equal(
    (await fs.readdir(directory)).some((entry) => entry.endsWith(".pending")),
    false,
  );
});

test("transaction intent removes same-id metadata for a mismatched payload before clearing", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-transaction-mismatch-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);
  const chat = await store.create({ title: "Mismatched pending payload" });
  const transaction = path.join(directory, `.chat-transaction.${chat.id}.pending`);
  await fs.writeFile(
    path.join(directory, `${chat.id}.json`),
    JSON.stringify({ ...chat, id: "different-chat-id" }),
    "utf-8",
  );
  await fs.writeFile(transaction, "1\n", { encoding: "utf-8", mode: 0o600 });

  const restarted = createChatStore(async () => directory);
  assert.deepEqual(await restarted.list(), []);
  assert.deepEqual(JSON.parse(await fs.readFile(path.join(directory, "index.json"), "utf-8")), []);
  await assert.rejects(fs.access(transaction));
});

test("transaction reconciliation preserves its marker and index on operational payload reads", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-transaction-io-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const initial = createChatStore(async () => directory);
  const chat = await initial.create({ title: "Retry pending payload read" });
  const payload = path.join(directory, `${chat.id}.json`);
  const transaction = path.join(directory, `.chat-transaction.${chat.id}.pending`);
  await fs.writeFile(transaction, "1\n", { encoding: "utf-8", mode: 0o600 });
  const indexBefore = await fs.readFile(path.join(directory, "index.json"), "utf-8");
  let failPayloadRead = true;
  const restarted = createChatStore(async () => directory, undefined, {
    readFile: async (target) => {
      if (failPayloadRead && target === payload) {
        const error = new Error(
          "injected transaction payload read failure",
        ) as NodeJS.ErrnoException;
        error.code = "EIO";
        throw error;
      }
      return fs.readFile(target, "utf-8");
    },
  });

  await assert.rejects(restarted.list(), (error: unknown) => {
    return (error as NodeJS.ErrnoException).code === "EIO";
  });
  assert.equal(await fs.readFile(path.join(directory, "index.json"), "utf-8"), indexBefore);
  await fs.access(transaction);

  failPayloadRead = false;
  assert.deepEqual(
    (await restarted.list()).map((entry) => entry.id),
    [chat.id],
  );
  await assert.rejects(fs.access(transaction));
});

test("persists reasoning only on assistant messages", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({});
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "Final answer.",
    reasoning: "Compare the available options.",
  });
  await store.appendMessage(chat.id, {
    role: "user",
    content: "A renderer cannot attach reasoning here.",
    reasoning: "Spoofed reasoning",
  });

  const updated = await store.get(chat.id);
  assert.equal(updated?.messages[0]?.reasoning, "Compare the available options.");
  assert.equal(updated?.messages[1]?.reasoning, undefined);
});

test("assistant turn stats survive restart and reach the renderer; malformed or misplaced stats do not", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-chat-store-turn-stats-");
  const store = createChatStore(async () => directory);
  const chat = await store.create({});
  const turnStats = {
    version: 1 as const,
    startedAt: 10_000,
    finishedAt: 22_400,
    usage: {
      input: 1_200,
      output: 830,
      cacheRead: 11_200,
      cacheWrite: 0,
      total: 13_230,
      requests: 2,
    },
  };
  await store.appendMessage(chat.id, { role: "assistant", content: "Answer.", turnStats });
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "Clock skew.",
    turnStats: { ...turnStats, finishedAt: 5 },
  });
  await store.appendMessage(chat.id, { role: "user", content: "Spoofed.", turnStats });

  const restarted = createChatStore(async () => directory);
  const loaded = await restarted.get(chat.id);
  assert.ok(loaded);
  assert.deepEqual(loaded.messages[0]?.turnStats, turnStats);
  assert.equal(loaded?.messages[1]?.turnStats, undefined);
  assert.equal(loaded?.messages[2]?.turnStats, undefined);
  assert.deepEqual(chatForRenderer(loaded)?.messages[0]?.turnStats, turnStats);
});

test("persists only normalized user skill provenance", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({});
  await store.appendMessage(chat.id, {
    role: "user",
    content: "Review this.",
    skill: { version: 1, name: "Review", source: "workspace" },
  });
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "Done.",
    skill: { version: 1, name: "Spoofed", source: "global" },
  });
  await store.appendMessage(chat.id, {
    role: "user",
    content: "Malformed marker.",
    skill: { version: 1, name: "Bad\nName", source: "configured" },
  });
  const updated = await store.get(chat.id);
  assert.deepEqual(updated?.messages[0]?.skill, {
    version: 1,
    name: "Review",
    source: "workspace",
  });
  assert.equal(updated?.messages[1]?.skill, undefined);
  assert.equal(updated?.messages[2]?.skill, undefined);
});

test("follow-up notices survive a restart on user messages only, in their exact shape", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-chat-notice-");
  const store = createChatStore(async () => directory);
  const chat = await store.create({});
  const notice = {
    version: 1,
    source: "background_job",
    tone: "failure",
    title: "Background job ended",
    summary: "npm run dev · exit code 1",
  } as const;
  await store.appendMessage(chat.id, {
    role: "user",
    content: "[Aiden follow-up: background job]\n…",
    notice,
  });
  await store.appendMessage(chat.id, { role: "assistant", content: "Looking.", notice } as never);
  await store.appendMessage(chat.id, {
    role: "user",
    content: "Spoofed card.",
    notice: { ...notice, onClick: "run" } as never,
  });

  const loaded = await createChatStore(async () => directory).get(chat.id);
  assert.deepEqual(loaded?.messages[0]?.notice, notice);
  assert.equal(loaded?.messages[1]?.notice, undefined, "assistant messages never carry a notice");
  assert.equal(loaded?.messages[2]?.notice, undefined, "an unknown shape is dropped");
  assert.deepEqual(chatForRenderer(loaded)?.messages[0]?.notice, notice);
});

test("the By voice marker survives a restart on user messages only", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-chat-voice-");
  const store = createChatStore(async () => directory);
  const chat = await store.create({});
  await store.appendMessage(chat.id, {
    role: "user",
    content: "Check the reset page too.",
    inputSource: "voice",
  });
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "On it.",
    inputSource: "voice",
  } as never);
  await store.appendMessage(chat.id, {
    role: "user",
    content: "Thanks.",
    inputSource: "dictation",
  } as never);

  const loaded = await createChatStore(async () => directory).get(chat.id);
  assert.deepEqual(
    loaded?.messages.map((message) => message.inputSource),
    ["voice", undefined, undefined],
    "only a user message keeps the marker, and only the known value",
  );
  assert.equal(chatForRenderer(loaded)?.messages[0]?.inputSource, "voice");
});

test("the From-the-lead-chat marker survives a restart on plain user messages only", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-chat-lead-");
  const store = createChatStore(async () => directory);
  const chat = await store.create({});
  await store.appendMessage(chat.id, {
    role: "user",
    content: "Run the tests.",
    fromLeadChat: true,
  });
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "On it.",
    fromLeadChat: true,
  } as never);
  await store.appendMessage(chat.id, {
    role: "user",
    content: "Also lint.",
    fromLeadChat: "yes",
  } as never);
  await store.appendMessage(chat.id, { role: "user", content: "Typed by the person." });

  const loaded = await createChatStore(async () => directory).get(chat.id);
  assert.deepEqual(
    loaded?.messages.map((message) => message.fromLeadChat),
    [true, undefined, undefined, undefined],
    "only a user message keeps the marker, and only the exact value",
  );
  assert.equal(chatForRenderer(loaded)?.messages[0]?.fromLeadChat, true);
});

test("renderer ownership is checked again at the atomic append commit", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-owner-guard-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  let current = true;
  const store = createChatStore(async () => directory, undefined, {
    syncFile: async (target) => {
      if (target.endsWith(".chat-write.tmp")) current = false;
    },
    syncDirectory: async () => undefined,
  });
  const chat = await store.create({});
  current = true;
  await assert.rejects(
    store.appendMessage(
      chat.id,
      { role: "user", content: "Must not commit" },
      { isCurrent: () => current },
    ),
    /no longer active/iu,
  );
  current = true;
  assert.deepEqual((await store.get(chat.id))?.messages, []);
});

test("chat creation rechecks renderer authority at its atomic commit", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-create-owner-guard-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  let current = true;
  const store = createChatStore(async () => directory, undefined, {
    syncFile: async (target) => {
      if (target.endsWith(".chat-write.tmp")) current = false;
    },
    syncDirectory: async () => undefined,
  });
  await assert.rejects(
    store.create({
      title: "Must not commit",
      assertCurrent: () => {
        if (!current) throw new Error("The renderer document is no longer active.");
      },
    }),
    /no longer active/iu,
  );
  assert.deepEqual(await store.list(), []);
});

test("persists only strict bounded subagent references on assistant messages", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({});
  const subagents: SubagentMessageReferenceV1 = {
    version: 1,
    generationId: "generation-1",
    runIds: ["run-1"],
    total: 1,
    completed: 1,
    failed: 0,
    timedOut: 0,
    interrupted: 0,
  };
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "Reviewed.",
    subagents,
  });
  await store.appendMessage(chat.id, {
    role: "user",
    content: "A renderer cannot attach child history here.",
    subagents,
  });
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "Malformed.",
    subagents: { ...subagents, completed: 0 },
  });
  const privateIds = [
    "sk-abcdefghijklmno",
    "c2stYWJjZGVmZ2hpamtsbW5v",
    "ONVS2YLCMNSGKZTHNBUWU23MNVXG6",
    "run-c2stYWJjZGVmZ2hpamtsbW5v-suffix",
  ];
  for (const privateId of privateIds) {
    await store.appendMessage(chat.id, {
      role: "assistant",
      content: "Private generation identifier.",
      subagents: { ...subagents, generationId: privateId },
    });
    await store.appendMessage(chat.id, {
      role: "assistant",
      content: "Private run identifier.",
      subagents: { ...subagents, runIds: [privateId] },
    });
  }

  const updated = await store.get(chat.id);
  assert.deepEqual(updated?.messages[0]?.subagents, subagents);
  assert.equal(updated?.messages[1]?.subagents, undefined);
  assert.equal(updated?.messages[2]?.subagents, undefined);
  for (const message of updated?.messages.slice(3) ?? []) {
    assert.equal(message.subagents, undefined);
  }
});

test("persists safe assistant milestones and drops invalid timeline data", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({});
  const timeline: GenerationTimeline = {
    version: 3,
    generationId: "generation-1",
    status: "completed",
    startedAt: 10,
    finishedAt: 20,
    steps: [
      {
        id: "tool-1",
        order: 0,
        kind: "tool",
        toolCallId: "call-1",
        toolName: "edit_file",
        label: "Edit file",
        status: "completed",
        startedAt: 11,
        updatedAt: 12,
        finishedAt: 12,
        contentOffset: 0,
        lineChanges: { additions: 7, deletions: 2 },
        target: "src/index.ts",
      },
    ],
  };

  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "Done.",
    timeline,
  });
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "Unsafe data is ignored.",
    timeline: {
      ...timeline,
      steps: [{ ...timeline.steps[0], target: "/Users/person/private.txt" }],
    } as GenerationTimeline,
  });
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "Short.",
    timeline: {
      ...timeline,
      steps: [{ ...timeline.steps[0], contentOffset: 99 }],
    },
  });
  await store.appendMessage(chat.id, {
    role: "user",
    content: "A renderer cannot attach milestones here.",
    timeline,
  });

  const updated = await store.get(chat.id);
  assert.deepEqual(updated?.messages[0]?.timeline, timeline);
  assert.equal(updated?.messages[1]?.timeline, undefined);
  assert.equal(updated?.messages[2]?.timeline, undefined);
  assert.equal(updated?.messages[3]?.timeline, undefined);
});

test("drops a timeline injected into a stored non-assistant message", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-store-tampered-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);
  const chat = await store.create({});
  const timeline: GenerationTimeline = {
    version: 3,
    generationId: "generation-1",
    status: "completed",
    startedAt: 10,
    finishedAt: 20,
    steps: [],
  };
  await fs.writeFile(
    path.join(directory, `${chat.id}.json`),
    JSON.stringify({
      ...chat,
      messages: [
        {
          id: "tampered-user",
          role: "user",
          content: "Hello",
          createdAt: 10,
          timeline,
          instructions: "PRIVATE INSTRUCTIONS",
          path: "/private/SKILL.md",
          skill: {
            version: 1,
            name: "Review",
            source: "workspace",
            invocationId: "private",
          },
          attachments: [
            {
              id: "attachment-1",
              name: "note.txt",
              mimeType: "text/plain",
              kind: "text",
              size: 4,
              text: "note",
              path: "/private/note.txt",
              instructions: "PRIVATE ATTACHMENT FIELD",
            },
          ],
        },
      ],
    }),
    "utf-8",
  );

  const loaded = (await store.get(chat.id))?.messages[0];
  assert.equal(loaded?.timeline, undefined);
  assert.equal(loaded?.skill, undefined);
  assert.equal("instructions" in (loaded as unknown as Record<string, unknown>), false);
  assert.equal("path" in (loaded as unknown as Record<string, unknown>), false);
  assert.deepEqual(loaded?.attachments, [
    {
      id: "attachment-1",
      name: "note.txt",
      mimeType: "text/plain",
      kind: "text",
      size: 4,
      text: "note",
    },
  ]);
});

test("an explicit generated rename preserves a newer manual title", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({ title: "Original title" });

  await store.rename(chat.id, "Manual title wins");
  const replaced = await store.replaceTitleIfUnchanged(
    chat.id,
    "Original title",
    "Generated Apple title",
  );

  assert.equal(replaced, null);
  assert.equal((await store.get(chat.id))?.title, "Manual title wins");
});

test("preserves every index entry during concurrent chat creation", async (t) => {
  const store = await testStore(t);
  await Promise.all(
    Array.from({ length: 12 }, (_, index) => store.create({ title: `Chat ${index}` })),
  );
  const chats = await store.list();
  assert.equal(chats.length, 12);
  assert.equal(new Set(chats.map((chat) => chat.id)).size, 12);
});

test("removes an indexed chat even when its payload is corrupt", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-corrupt-remove-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);
  const chat = await store.create({ title: "Corrupt payload" });
  const payload = path.join(directory, `${chat.id}.json`);
  await fs.writeFile(payload, "{not-json", "utf-8");

  assert.equal(await store.get(chat.id), null);
  await store.remove(chat.id);

  await assert.rejects(fs.access(payload));
  assert.equal(
    (await store.list()).some((entry) => entry.id === chat.id),
    false,
  );
});

test("a torn chat payload is set aside with its bytes intact and counted", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-quarantine-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  let notices = 0;
  const store = createChatStore(async () => directory, undefined, {
    onQuarantine: () => {
      notices += 1;
    },
  });
  const damaged = await store.create({ title: "Damaged" });
  const survivor = await store.create({ title: "Survivor" });
  const torn = '{"id":"' + damaged.id + '","title":"Damaged","messages":[{"role":"us';
  await fs.writeFile(path.join(directory, `${damaged.id}.json`), torn, "utf-8");

  assert.equal(await store.get(damaged.id), null);

  // The damaged chat leaves the list, but its original bytes survive aside.
  assert.deepEqual(
    (await store.list()).map((chat) => chat.id),
    [survivor.id],
  );
  await assert.rejects(fs.access(path.join(directory, `${damaged.id}.json`)));
  const aside = (await fs.readdir(directory)).filter(
    (name) => name.startsWith(`.${damaged.id}.json.`) && name.endsWith(".corrupt"),
  );
  assert.equal(aside.length, 1);
  assert.equal(await fs.readFile(path.join(directory, aside[0]!), "utf-8"), torn);
  assert.equal(await store.quarantinedPayloadCount(), 1);
  assert.equal(notices, 1);

  // A later chat with the same identity cannot overwrite the rescued bytes.
  const restarted = createChatStore(async () => directory);
  assert.equal(await restarted.quarantinedPayloadCount(), 1);
  assert.deepEqual(
    (await restarted.list()).map((chat) => chat.id),
    [survivor.id],
  );
});

test("legacy indented chat payloads still load and are rewritten compactly", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-indented-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const chat = {
    id: "indented-chat",
    title: "Indented",
    workspaceId: "default",
    createdAt: 10,
    updatedAt: 20,
    messages: [{ id: "m1", role: "user", content: "Hello", createdAt: 10 }],
  };
  await fs.writeFile(path.join(directory, "index.json"), JSON.stringify([chat], null, 2));
  await fs.writeFile(path.join(directory, `${chat.id}.json`), JSON.stringify(chat, null, 2));
  const store = createChatStore(async () => directory);

  assert.equal((await store.list())[0]?.title, "Indented");
  await store.appendMessage(chat.id, { role: "assistant", content: "Hi" });

  const restarted = createChatStore(async () => directory);
  assert.deepEqual(
    (await restarted.get(chat.id))?.messages.map((message) => message.content),
    ["Hello", "Hi"],
  );
  const stored = await fs.readFile(path.join(directory, `${chat.id}.json`), "utf-8");
  assert.equal(stored.includes("\n"), false);
});

test("appending to one chat reads only that chat's payload once the index is verified", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-read-amplification-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const reads: string[] = [];
  const store = createChatStore(async () => directory, undefined, {
    readFile: async (target) => {
      reads.push(path.basename(target));
      return fs.readFile(target, "utf-8");
    },
  });
  const chats = [];
  for (let index = 0; index < 6; index += 1) {
    chats.push(await store.create({ title: `Chat ${index}` }));
  }
  await store.list();

  reads.length = 0;
  await store.appendMessage(chats[2]!.id, { role: "user", content: "only me" });
  const listed = await store.list();

  assert.deepEqual(reads, [`${chats[2]!.id}.json`]);
  assert.equal(listed[0]?.id, chats[2]!.id);
  assert.equal(listed[0]?.preview, "only me");
  assert.equal(listed.length, 6);
});

test("a slow write to one chat does not block writes to another chat", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-per-chat-queue-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const blockedIdRef: { current?: string } = {};
  let releaseBlocked!: () => void;
  const blocked = new Promise<void>((resolve) => {
    releaseBlocked = resolve;
  });
  const store = createChatStore(async () => directory, undefined, {
    syncFile: async (target) => {
      if (
        blockedIdRef.current &&
        path.basename(target).startsWith(`.${blockedIdRef.current}.json.`)
      ) {
        await blocked;
      }
    },
    syncDirectory: async () => undefined,
  });
  const slow = await store.create({ title: "Slow" });
  const fast = await store.create({ title: "Fast" });
  blockedIdRef.current = slow.id;

  const slowAppend = store.appendMessage(slow.id, { role: "user", content: "large" });
  const sameChatFollowUp = store.rename(slow.id, "Renamed after append");
  await store.appendMessage(fast.id, { role: "user", content: "quick" });

  assert.deepEqual(
    (await store.get(fast.id))?.messages.map((message) => message.content),
    ["quick"],
  );
  // The slow append has not committed yet; its payload is still the old one.
  const pending = JSON.parse(
    await fs.readFile(path.join(directory, `${slow.id}.json`), "utf-8"),
  ) as { messages: unknown[] };
  assert.equal(pending.messages.length, 0);

  releaseBlocked();
  await slowAppend;
  const renamed = await sameChatFollowUp;
  // Same-chat operations stay ordered: the rename saw the appended message.
  assert.deepEqual(
    renamed.messages.map((message) => message.content),
    ["large"],
  );
  const listed = await store.list();
  assert.deepEqual(listed.map((chat) => [chat.title, chat.preview]).sort(), [
    ["Fast", "quick"],
    ["Renamed after append", "large"],
  ]);
});

test("same-chat calls commit in call order even when index checks finish out of order", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-admission-order-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  let delayNextLookup = false;
  const store = createChatStore(async () => {
    if (delayNextLookup) {
      // Hold the first call's index check so the second call's finishes first.
      delayNextLookup = false;
      await new Promise((resolve) => setTimeout(resolve, 25));
    }
    return directory;
  });
  const chat = await store.create({ title: "Ordered" });
  await store.list();

  delayNextLookup = true;
  const appended = store.appendMessage(chat.id, { role: "user", content: "first" });
  const renamed = store.rename(chat.id, "Renamed second");

  await appended;
  assert.deepEqual(
    (await renamed).messages.map((message) => message.content),
    ["first"],
  );
});

test("rejects a valid chat payload whose identity differs from its storage key", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-mismatched-id-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);
  const chat = await store.create({ title: "Storage-bound chat" });
  await fs.writeFile(
    path.join(directory, `${chat.id}.json`),
    JSON.stringify({ ...chat, id: "different-chat-id" }),
    "utf-8",
  );

  assert.equal(await store.get(chat.id), null);
});

test("quarantines a corrupt index and reconstructs surviving chats during deletion", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-corrupt-index-remove-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);
  const removed = await store.create({ title: "Remove me" });
  const survivor = await store.create({ title: "Keep me" });
  await fs.writeFile(path.join(directory, "index.json"), '[{"id":"truncated"', "utf-8");

  await store.remove(removed.id);

  await assert.rejects(fs.access(path.join(directory, `${removed.id}.json`)));
  assert.deepEqual(
    (await store.list()).map((entry) => entry.id),
    [survivor.id],
  );
  const entries = await fs.readdir(directory);
  assert.equal(
    entries.some((entry) => /^\.index\.json\..+\.corrupt$/u.test(entry)),
    true,
  );
  assert.equal(
    entries.some((entry) => /\.(?:chat-delete|index-write)\.tmp$/u.test(entry)),
    false,
  );

  const restarted = createChatStore(async () => directory);
  assert.deepEqual(
    (await restarted.list()).map((entry) => entry.id),
    [survivor.id],
  );
});

test("corrupt-index recovery aborts on operational payload reads without publishing an empty index", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-recovery-io-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  let rejectedPayload: string | undefined;
  const store = createChatStore(async () => directory, undefined, {
    readFile: async (target) => {
      if (target === rejectedPayload) {
        const error = new Error("injected payload I/O failure") as NodeJS.ErrnoException;
        error.code = "EIO";
        throw error;
      }
      return fs.readFile(target, "utf-8");
    },
  });
  const chat = await store.create({ title: "Survives transient I/O" });
  const payload = path.join(directory, `${chat.id}.json`);
  const corruptIndex = '[{"id":"truncated"';
  await fs.writeFile(path.join(directory, "index.json"), corruptIndex, "utf-8");
  rejectedPayload = payload;

  await assert.rejects(store.list(), (error: unknown) => {
    return (error as NodeJS.ErrnoException).code === "EIO";
  });
  assert.equal(await fs.readFile(path.join(directory, "index.json"), "utf-8"), corruptIndex);
  assert.equal(
    (await fs.readdir(directory)).some((entry) => /^\.index\.json\..+\.corrupt$/u.test(entry)),
    false,
  );

  rejectedPayload = undefined;
  assert.deepEqual(
    (await store.list()).map((entry) => entry.id),
    [chat.id],
  );
});

test("a fully valid index is rebound to same-id payloads and canonical payload metadata", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-valid-index-binding-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const initial = createChatStore(async () => directory);
  const missing = await initial.create({ title: "Missing payload ghost" });
  const mismatched = await initial.create({
    title: "Mismatched payload ghost",
  });
  const survivor = await initial.create({
    title: "Canonical payload title",
    workspaceId: "payload-workspace",
    providerId: "payload-provider",
    model: "payload-model",
  });
  const metadata = (chat: typeof survivor) => {
    const { messages: _messages, ...meta } = chat;
    return meta;
  };
  await fs.rm(path.join(directory, `${missing.id}.json`));
  await fs.writeFile(
    path.join(directory, `${mismatched.id}.json`),
    JSON.stringify({ ...mismatched, id: "different-chat-id" }),
    "utf-8",
  );
  const staleSurvivor = {
    ...metadata(survivor),
    title: "Stale index title",
    workspaceId: "stale-index-workspace",
    providerId: "stale-index-provider",
    model: "stale-index-model",
    updatedAt: survivor.updatedAt - 1,
  };
  await fs.writeFile(
    path.join(directory, "index.json"),
    JSON.stringify([metadata(missing), metadata(mismatched), staleSurvivor]),
    "utf-8",
  );

  const restarted = createChatStore(async () => directory);
  assert.deepEqual(await restarted.list("stale-index-workspace"), []);
  assert.deepEqual(await restarted.list("payload-workspace"), [metadata(survivor)]);
  const persisted = JSON.parse(
    await fs.readFile(path.join(directory, "index.json"), "utf-8"),
  ) as Array<Record<string, unknown>>;
  assert.equal(persisted.length, 1);
  assert.match(String(persisted[0]?.fileStamp ?? ""), /^v1:\d+:\d+:-?\d+$/u);
  const { fileStamp: _persistedStamp, ...persistedPublicMeta } = persisted[0]!;
  assert.deepEqual(persistedPublicMeta, metadata(survivor));
  assert.equal(
    (await fs.readdir(directory)).some((entry) => /^\.index\.json\..+\.corrupt$/u.test(entry)),
    false,
  );
});

test("a valid index remains intact when canonical payload validation hits transient I/O", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-valid-index-io-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const initial = createChatStore(async () => directory);
  const chat = await initial.create({ title: "Retry valid index payload" });
  const payload = path.join(directory, `${chat.id}.json`);
  const indexPath = path.join(directory, "index.json");
  // Drop fileStamp to simulate a legacy/mismatched row that forces payload validation
  // under the default deferred-startup path.
  const unstampedIndex = (
    JSON.parse(await fs.readFile(indexPath, "utf-8")) as Array<Record<string, unknown>>
  ).map(({ fileStamp: _stamp, ...rest }) => rest);
  const indexBefore = JSON.stringify(unstampedIndex);
  await fs.writeFile(indexPath, indexBefore, "utf-8");

  let failPayloadRead = true;
  const restarted = createChatStore(async () => directory, undefined, {
    readFile: async (target) => {
      if (failPayloadRead && target === payload) {
        const error = new Error(
          "injected valid-index payload read failure",
        ) as NodeJS.ErrnoException;
        error.code = "EIO";
        throw error;
      }
      return fs.readFile(target, "utf-8");
    },
  });

  await assert.rejects(restarted.list(), (error: unknown) => {
    return (error as NodeJS.ErrnoException).code === "EIO";
  });
  assert.equal(await fs.readFile(indexPath, "utf-8"), indexBefore);
  assert.equal(
    (await fs.readdir(directory)).some((entry) => /^\.index\.json\..+\.corrupt$/u.test(entry)),
    false,
  );

  failPayloadRead = false;
  const expectedMeta = {
    id: chat.id,
    title: chat.title,
    workspaceId: chat.workspaceId,
    providerId: chat.providerId,
    model: chat.model,
    summaryRevision: chat.summaryRevision,
    createdAt: chat.createdAt,
    updatedAt: chat.updatedAt,
  };
  assert.deepEqual(await restarted.list(), [expectedMeta]);

  // Explicit eager verification (deferStartupIndexVerification: false) preserves
  // the stamped index across transient EIO too.
  const stampedBefore = await fs.readFile(indexPath, "utf-8");
  failPayloadRead = true;
  const eager = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: false,
    readFile: async (target) => {
      if (failPayloadRead && target === payload) {
        const error = new Error(
          "injected eager valid-index payload read failure",
        ) as NodeJS.ErrnoException;
        error.code = "EIO";
        throw error;
      }
      return fs.readFile(target, "utf-8");
    },
  });
  await assert.rejects(eager.list(), (error: unknown) => {
    return (error as NodeJS.ErrnoException).code === "EIO";
  });
  assert.equal(await fs.readFile(indexPath, "utf-8"), stampedBefore);
  failPayloadRead = false;
  assert.deepEqual(await eager.list(), [expectedMeta]);
});

test("summary metadata fails closed when chat state exists without an index", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-summary-missing-index-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const payload = path.join(directory, "crash-left-chat.json");
  await fs.writeFile(payload, JSON.stringify({ messages: ["must not be read"] }), "utf-8");
  const payloadReads: string[] = [];
  const store = createChatStore(async () => directory, undefined, {
    readFile: async (target) => {
      if (target === payload) payloadReads.push(target);
      return fs.readFile(target, "utf-8");
    },
  });

  await assert.rejects(store.listSummaryMetadata(), /summary index is unavailable/u);
  assert.deepEqual(payloadReads, []);
  await fs.rm(payload);
  assert.deepEqual(await store.listSummaryMetadata(), []);
});

test("mixed-index recovery reconstructs only successfully validated same-id payloads", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-mixed-index-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);
  const missing = await store.create({ title: "Missing payload ghost" });
  const mismatched = await store.create({ title: "Mismatched payload ghost" });
  const survivor = await store.create({ title: "Validated survivor" });
  const metadata = (chat: typeof survivor) => {
    const { messages: _messages, ...meta } = chat;
    return meta;
  };
  await fs.rm(path.join(directory, `${missing.id}.json`));
  await fs.writeFile(
    path.join(directory, `${mismatched.id}.json`),
    JSON.stringify({ ...mismatched, id: "different-chat-id" }),
    "utf-8",
  );
  await fs.writeFile(
    path.join(directory, "index.json"),
    JSON.stringify([
      metadata(missing),
      metadata(mismatched),
      metadata(survivor),
      { id: false, title: "invalid entry" },
    ]),
    "utf-8",
  );

  assert.deepEqual(
    (await store.list()).map((entry) => entry.id),
    [survivor.id],
  );
  assert.deepEqual(
    (
      JSON.parse(await fs.readFile(path.join(directory, "index.json"), "utf-8")) as Array<{
        id: string;
      }>
    ).map((entry) => entry.id),
    [survivor.id],
  );
});

test("keeps the chat index when payload removal fails operationally", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-remove-failure-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);
  const chat = await store.create({ title: "Keep indexed" });
  const payload = path.join(directory, `${chat.id}.json`);
  await fs.rm(payload);
  await fs.mkdir(payload);

  await assert.rejects(store.remove(chat.id));

  assert.equal((await fs.stat(payload)).isDirectory(), true);
  await assert.rejects(store.list(), (error: unknown) => {
    return (error as NodeJS.ErrnoException).code === "EISDIR";
  });
  assert.equal(
    (
      JSON.parse(await fs.readFile(path.join(directory, "index.json"), "utf-8")) as Array<{
        id: string;
      }>
    ).some((entry) => entry.id === chat.id),
    true,
  );
});

test("rejects a traversal-shaped chat id before removing any payload", async (t) => {
  const store = await testStore(t);
  await assert.rejects(store.remove("../outside"), /Invalid chat id/u);
});

test("loads legacy Gemini chat identities through the native Google provider", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-google-migration-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const chat = {
    id: "legacy-chat",
    title: "Legacy Gemini",
    workspaceId: "default",
    providerId: "gemini",
    model: "gemini-2.5-pro",
    createdAt: 10,
    updatedAt: 20,
    messages: [],
  };
  await fs.writeFile(path.join(directory, "index.json"), JSON.stringify([chat]), "utf-8");
  await fs.writeFile(path.join(directory, "legacy-chat.json"), JSON.stringify(chat), "utf-8");
  const store = createChatStore(async () => directory);

  assert.equal((await store.list())[0]?.providerId, "google");
  assert.equal((await store.get("legacy-chat"))?.providerId, "google");
});

test("persists a protected custom alias for historical chats", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-provider-alias-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const chat = {
    id: "legacy-openai-chat",
    title: "Work gateway",
    workspaceId: "default",
    providerId: "openai",
    model: "work-model",
    createdAt: 10,
    updatedAt: 20,
    messages: [],
  };
  await fs.writeFile(path.join(directory, "index.json"), JSON.stringify([chat]), "utf-8");
  await fs.writeFile(
    path.join(directory, "legacy-openai-chat.json"),
    JSON.stringify(chat),
    "utf-8",
  );
  const store = createChatStore(
    async () => directory,
    async (providerId) => (providerId === "openai" ? "custom:openai-legacy" : providerId),
  );

  assert.equal((await store.list())[0]?.providerId, "custom:openai-legacy");
  assert.equal((await store.get(chat.id))?.providerId, "custom:openai-legacy");
  const index = JSON.parse(
    await fs.readFile(path.join(directory, "index.json"), "utf-8"),
  ) as (typeof chat)[];
  const stored = JSON.parse(
    await fs.readFile(path.join(directory, "legacy-openai-chat.json"), "utf-8"),
  ) as typeof chat;
  assert.equal(index[0]?.providerId, "custom:openai-legacy");
  assert.equal(stored.providerId, "custom:openai-legacy");
});

test("moves an empty chat between workspace lists", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({ workspaceId: "first" });

  const moved = await store.moveEmptyChatToWorkspace(chat.id, "second");

  assert.equal(moved.workspaceId, "second");
  assert.equal((await store.list("first")).length, 0);
  assert.deepEqual(
    (await store.list("second")).map((entry) => entry.id),
    [chat.id],
  );
});

test("assistant persistence fails closed when its generation workspace is stale", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({ workspaceId: "first" });
  await store.moveEmptyChatToWorkspace(chat.id, "second");

  await assert.rejects(
    store.appendMessage(
      chat.id,
      { role: "assistant", content: "stale workspace result" },
      { expectedWorkspaceId: "first" },
    ),
    /workspace changed/u,
  );

  const current = await store.get(chat.id);
  assert.equal(current?.workspaceId, "second");
  assert.deepEqual(current?.messages, []);
});

test("does not move a chat after its conversation has started", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({ workspaceId: "first" });
  await store.appendMessage(chat.id, {
    role: "user",
    content: "Keep this chat here",
  });

  await assert.rejects(
    store.moveEmptyChatToWorkspace(chat.id, "second"),
    /Only a new chat can change workspaces/,
  );
  assert.equal((await store.get(chat.id))?.workspaceId, "first");
});

test("persists a per-chat Computer Use grant without reordering the chat index", async (t) => {
  const store = await testStore(t);
  const older = await store.create({ title: "Older" });
  await new Promise((resolve) => setTimeout(resolve, 2));
  const newer = await store.create({ title: "Newer" });

  const allowed = await store.setComputerUseAllowed(older.id, true);
  assert.equal(allowed.computerUseAllowed, true);
  assert.equal((await store.get(older.id))?.computerUseAllowed, true);
  assert.equal((await store.get(newer.id))?.computerUseAllowed, undefined);
  assert.deepEqual(
    (await store.list()).map((chat) => chat.id),
    [newer.id, older.id],
  );

  await store.setComputerUseAllowed(older.id, false);
  assert.equal((await store.get(older.id))?.computerUseAllowed, undefined);
});

test("a Computer Use continue marker survives reopening the store until cleared", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-chat-store-");
  const first = createChatStore(async () => directory);
  const chat = await first.create({ title: "Waiting on setup" });
  await first.appendMessage(chat.id, { role: "user", content: "Open Notes" });

  const marked = await first.setComputerUsePendingContinue(chat.id, true);
  assert.equal(marked.computerUsePendingContinue, true);

  // A fresh store over the same directory stands in for relaunching Aiden.
  const reopened = createChatStore(async () => directory);
  const restored = await reopened.get(chat.id);
  assert.equal(restored?.computerUsePendingContinue, true);
  assert.equal(restored?.messages.length, 1);

  const cleared = await reopened.setComputerUsePendingContinue(chat.id, false);
  assert.equal(cleared.computerUsePendingContinue, undefined);
  assert.equal(
    (await createChatStore(async () => directory).get(chat.id))?.computerUsePendingContinue,
    undefined,
  );
});

test("Computer Use access setters reject a missing chat", async (t) => {
  const store = await testStore(t);
  await assert.rejects(store.setComputerUsePendingContinue("missing-chat", false), /not found/u);
  await assert.rejects(store.setComputerUseAllowed("missing-chat", true), /not found/u);
});

test("the summary index records when assistant output was last persisted", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({});
  await store.appendMessage(chat.id, { role: "user", content: "Hello" });
  const beforeReply = (await store.list()).find((meta) => meta.id === chat.id);
  assert.equal(beforeReply?.lastAssistantAt, undefined);

  await store.appendMessage(chat.id, { role: "assistant", content: "Hi there" });
  const replied = await store.get(chat.id);
  const assistant = replied?.messages.find((message) => message.role === "assistant");
  const afterReply = (await store.list()).find((meta) => meta.id === chat.id);
  assert.equal(afterReply?.lastAssistantAt, assistant?.createdAt);
  assert.equal(afterReply?.lastAssistantSequence, 1);

  // A later user turn does not move the assistant output time.
  await store.appendMessage(chat.id, { role: "user", content: "Thanks" });
  const afterUser = (await store.list()).find((meta) => meta.id === chat.id);
  assert.equal(afterUser?.lastAssistantAt, assistant?.createdAt);
  assert.equal(afterUser?.lastAssistantSequence, 1);
  assert.equal(afterUser?.lastAssistantFailed, undefined);
});

test("a failed turn counts as new assistant output and is marked failed until a reply succeeds", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-chat-store-");
  const store = createChatStore(async () => directory);
  const chat = await store.create({});
  await store.appendMessage(chat.id, { role: "user", content: "Hello" });
  // A provider failure that produced no text is still news for the sidebar.
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "",
    providerFailure: { version: 1, category: "network", attempts: 1, retryExhausted: false },
  });
  const failed = await store.get(chat.id);
  const failure = failed?.messages[failed.messages.length - 1];
  const afterFailure = (await store.list()).find((meta) => meta.id === chat.id);
  assert.equal(afterFailure?.lastAssistantAt, failure?.createdAt);
  assert.equal(afterFailure?.lastAssistantSequence, 1);
  assert.equal(afterFailure?.lastAssistantFailed, true);

  // The flag survives a cold index read.
  const reopened = createChatStore(async () => directory);
  assert.equal(
    (await reopened.list()).find((meta) => meta.id === chat.id)?.lastAssistantFailed,
    true,
  );

  await store.appendMessage(chat.id, { role: "user", content: "Try again" });
  await store.appendMessage(chat.id, { role: "assistant", content: "Done this time" });
  const recovered = (await store.list()).find((meta) => meta.id === chat.id);
  assert.equal(recovered?.lastAssistantSequence, 3);
  assert.equal(recovered?.lastAssistantFailed, undefined);

  // A Stop is a cancellation, not a failure.
  await store.appendMessage(chat.id, { role: "user", content: "Another" });
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "Partial",
    timeline: {
      version: 3,
      generationId: "gen-stop",
      status: "cancelled",
      startedAt: 1,
      finishedAt: 2,
      steps: [],
    },
  });
  assert.equal(
    (await store.list()).find((meta) => meta.id === chat.id)?.lastAssistantFailed,
    undefined,
  );

  // A runtime failure after partial text has no provider failure, only a failed timeline.
  await store.appendMessage(chat.id, { role: "user", content: "Once more" });
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "Partial before the runtime failed",
    timeline: {
      version: 3,
      generationId: "gen-host",
      status: "failed",
      startedAt: 1,
      finishedAt: 2,
      steps: [],
    },
  });
  assert.equal((await store.list()).find((meta) => meta.id === chat.id)?.lastAssistantFailed, true);
});

test("loads legacy Azure chat identities through the renamed native provider", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-google-migration-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const chat = {
    id: "legacy-chat",
    title: "Legacy Gemini",
    workspaceId: "default",
    providerId: "azure-openai-responses",
    model: "deployment",
    createdAt: 10,
    updatedAt: 20,
    messages: [],
  };
  await fs.writeFile(path.join(directory, "index.json"), JSON.stringify([chat]), "utf-8");
  await fs.writeFile(path.join(directory, "legacy-chat.json"), JSON.stringify(chat), "utf-8");
  const store = createChatStore(async () => directory);

  assert.equal((await store.list())[0]?.providerId, "azure");
  assert.equal((await store.get("legacy-chat"))?.providerId, "azure");
});

test("feature-owned chats leave regular listings but stay in the full index across a restart", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-chat-store-owner-");
  const owner = { kind: "design-project" as const, projectId: "project-1" };
  const store = createChatStore(async () => directory);
  const regular = await store.create({ workspaceId: "default" });
  const assistant = await store.create({ workspaceId: "assistant" });
  // No workspace: an owned chat lands in "default", which is exactly where a leak would show.
  const owned = await store.create({ owner });

  assert.deepEqual(
    new Set((await store.listRegular()).map(({ id }) => id)),
    new Set([regular.id, assistant.id]),
  );
  assert.deepEqual(
    (await store.listRegular("default")).map(({ id }) => id),
    [regular.id],
  );

  const restarted = createChatStore(async () => directory);
  assert.deepEqual(
    new Set((await restarted.list()).map(({ id }) => id)),
    new Set([regular.id, assistant.id, owned.id]),
  );
  assert.deepEqual(
    (await restarted.listSummaryMetadata()).find(({ id }) => id === owned.id)?.owner,
    owner,
  );
  assert.deepEqual((await restarted.get(owned.id))?.owner, owner);
  assert.deepEqual(
    (await restarted.listRegular("default")).map(({ id }) => id),
    [regular.id],
  );
});

test("an owner is main-only, exclusive with Bots, and never copied", async (t) => {
  const store = await testStore(t);
  const owner = { kind: "design-project" as const, projectId: "project-1" };
  await assert.rejects(store.create({ botId: "bot-1", owner }), /Invalid chat owner/u);
  await assert.rejects(
    store.create({ owner: { kind: "design-project", projectId: "../escape" } }),
    /Invalid chat owner/u,
  );
  const owned = await store.create({ owner });
  await store.appendMessage(owned.id, { role: "user", content: "A pricing page" });
  await assert.rejects(
    store.copyVisibleHistory({ sourceChatId: owned.id }),
    (error: unknown) => error instanceof ChatForkError && error.code === "ineligible",
  );
  assert.equal((await store.list()).length, 1);
});

test("renderer-authored appends cannot write into a feature-owned conversation", async (t) => {
  const store = await testStore(t);
  const owned = await store.create({ owner: { kind: "design-project", projectId: "project-1" } });
  const regular = await store.create({ workspaceId: "default" });
  await assert.rejects(
    store.appendMessage(
      owned.id,
      { role: "user", content: "steer the design" },
      { rejectFeatureOwned: true },
    ),
    /belongs to another Aiden feature/u,
  );
  assert.equal((await store.get(owned.id))?.messages.length, 0);
  // The main-owned design run still writes its own turns.
  await store.appendMessage(owned.id, { role: "user", content: "Explore a pricing page" });
  assert.equal((await store.get(owned.id))?.messages.length, 1);
  await store.appendMessage(
    regular.id,
    { role: "user", content: "hello" },
    { rejectFeatureOwned: true },
  );
  assert.equal((await store.get(regular.id))?.messages.length, 1);
});

test("design mode persists per chat across a restart without reordering it", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-design-mode-store-");
  const first = createChatStore(async () => directory);
  const chat = await first.create({ workspaceId: "workspace-1", title: "Landing hero" });
  const other = await first.create({ workspaceId: "workspace-1", title: "Pricing" });

  const on = await first.setDesignMode(chat.id, true);
  assert.equal(on.designMode, true);
  assert.equal(on.updatedAt, chat.updatedAt);

  const restarted = createChatStore(async () => directory);
  assert.equal((await restarted.get(chat.id))?.designMode, true);
  const metas = await restarted.list();
  assert.equal(metas.find((meta) => meta.id === chat.id)?.designMode, true);
  assert.equal("designMode" in metas.find((meta) => meta.id === other.id)!, false);
  assert.equal("designMode" in (await restarted.get(other.id))!, false);

  const off = await restarted.setDesignMode(chat.id, false);
  assert.equal("designMode" in off, false);
  const again = createChatStore(async () => directory);
  assert.equal("designMode" in (await again.get(chat.id))!, false);
  assert.equal("designMode" in (await again.list()).find((meta) => meta.id === chat.id)!, false);
});

test("every committed chat write rotates summaryRevision and keeps the index token in sync", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({ id: "rotation-store", title: "Rotation" });
  const payloadToken = async () => (await store.get(chat.id))?.summaryRevision;
  const indexToken = async () =>
    (await store.listSummaryMetadata()).find((meta) => meta.id === chat.id)?.summaryRevision;
  const assertRotated = async (before: string | undefined) => {
    const after = await payloadToken();
    assert.match(after ?? "", /^rev_[A-Za-z0-9_-]{43}$/u);
    assert.notEqual(after, before);
    assert.equal(await indexToken(), after);
    return after;
  };

  let current = chat.summaryRevision;
  const appended = await store.appendMessage(chat.id, { role: "user", content: "Hello" });
  current = await assertRotated(current);
  assert.equal(appended.summaryRevision, current);

  const renamed = await store.rename(chat.id, "Renamed");
  current = await assertRotated(current);
  assert.equal(renamed.summaryRevision, current);

  const allowed = await store.setComputerUseAllowed(chat.id, true);
  current = await assertRotated(current);
  assert.equal(allowed.summaryRevision, current);
  const allowedAgain = await store.setComputerUseAllowed(chat.id, true);
  assert.equal(allowedAgain.summaryRevision, current);

  const designOn = await store.setDesignMode(chat.id, true);
  current = await assertRotated(current);
  assert.equal(designOn.summaryRevision, current);
  const designAgain = await store.setDesignMode(chat.id, true);
  assert.equal(designAgain.summaryRevision, current);
  assert.equal(await indexToken(), current);

  assert.equal(await store.clearMessages(chat.id), true);
  current = await assertRotated(current);
  assert.equal(await store.clearMessages(chat.id), false);
  assert.equal(await payloadToken(), current);
  assert.equal(await indexToken(), current);
});

test("chat removal observers fire for deletes and stop after unsubscribing", async (t) => {
  const store = await testStore(t);
  const removed: string[] = [];
  const unsubscribe = store.onChatRemoved((chatId) => removed.push(chatId));
  const first = await store.create({ title: "First" });
  const second = await store.create({ title: "Second" });
  await store.remove(first.id);
  assert.deepEqual(removed, [first.id]);
  unsubscribe();
  await store.remove(second.id);
  assert.deepEqual(removed, [first.id]);
});

test("repeating a design mode change leaves the chat untouched", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({ workspaceId: "workspace-1" });
  const first = await store.setDesignMode(chat.id, true);
  const [revision] = (await store.list()).map((meta) => meta.summaryRevision);
  const second = await store.setDesignMode(chat.id, true);
  assert.equal(second.updatedAt, first.updatedAt);
  assert.equal((await store.list())[0]?.summaryRevision, revision);
  const cleared = await store.setDesignMode(chat.id, false);
  const clearedAgain = await store.setDesignMode(chat.id, false);
  assert.equal(clearedAgain.updatedAt, cleared.updatedAt);
});

test("a fork or copy of a design-mode chat starts in the normal layout", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({ workspaceId: "workspace-1" });
  await store.appendMessage(chat.id, { role: "user", content: "Make a pricing page" });
  const saved = await store.appendMessage(chat.id, {
    role: "assistant",
    content: "Here are three.",
  });
  await store.setDesignMode(chat.id, true);
  const forked = await store.copyVisibleHistory({
    sourceChatId: chat.id,
    throughAssistantMessageId: saved.messages[1]!.id,
  });
  assert.equal("designMode" in forked, false);
  assert.equal("designMode" in (await store.get(forked.id))!, false);
  assert.equal((await store.get(chat.id))?.designMode, true);
});

test("design mode is refused for Bot, Assistant and feature-owned chats", async (t) => {
  const store = await testStore(t);
  const bot = await store.create({ botId: "bot:designer" });
  const assistant = await store.create({ workspaceId: "assistant" });
  const owned = await store.create({ owner: { kind: "design-project", projectId: "project-1" } });
  for (const chat of [bot, assistant, owned]) {
    await assert.rejects(
      store.setDesignMode(chat.id, true),
      (error: unknown) =>
        error instanceof ChatStoreError && error.code === "design-mode-unavailable",
    );
    assert.equal("designMode" in (await store.get(chat.id))!, false);
  }
  await assert.rejects(store.setDesignMode("missing-chat", true), /not found/u);
});

test("a design mode change and a rename on the same chat both survive", async (t) => {
  const store = await testStore(t);
  const chat = await store.create({ workspaceId: "workspace-1", title: "Draft" });
  await Promise.all([store.rename(chat.id, "Landing hero"), store.setDesignMode(chat.id, true)]);
  const saved = await store.get(chat.id);
  assert.equal(saved?.title, "Landing hero");
  assert.equal(saved?.designMode, true);
});

test("a stored design mode value other than true reads as off", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-design-mode-garbled-");
  const store = createChatStore(async () => directory);
  const chat = await store.create({ workspaceId: "workspace-1" });
  const file = path.join(directory, `${chat.id}.json`);
  const payload = JSON.parse(await fs.readFile(file, "utf8")) as Record<string, unknown>;
  await fs.writeFile(file, JSON.stringify({ ...payload, designMode: "yes" }));
  const restarted = createChatStore(async () => directory);
  const restored = await restarted.get(chat.id);
  assert.ok(restored);
  assert.equal("designMode" in restored, false);
});

test("getMeta answers from the index without reading the chat's transcript", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-chat-meta-");
  const seeding = createChatStore(async () => directory);
  const chat = await seeding.create({ workspaceId: "workspace-1", title: "Landing hero" });
  await seeding.setDesignMode(chat.id, true);

  const transcriptReads: string[] = [];
  const store = createChatStore(async () => directory, undefined, {
    readFile: async (target) => {
      if (path.basename(target) === `${chat.id}.json`) transcriptReads.push(target);
      return fs.readFile(target, "utf-8");
    },
  });
  // Opening the store verifies the index against its payloads once; per-chat reads come after.
  await store.list();
  transcriptReads.length = 0;
  const meta = await store.getMeta(chat.id);
  assert.equal(meta?.id, chat.id);
  assert.equal(meta?.workspaceId, "workspace-1");
  assert.equal(meta?.designMode, true);
  assert.equal(meta?.title, "Landing hero");
  assert.deepEqual(transcriptReads, []);
  await store.get(chat.id);
  assert.equal(transcriptReads.length > 0, true, "a full read does open the transcript");

  assert.equal(await store.getMeta("no-such-chat"), null);
  await store.setDesignMode(chat.id, false);
  assert.equal("designMode" in (await store.getMeta(chat.id))!, false);
});

const GRAB_TINY_PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const GRAB_TINY_PNG_BYTES = Buffer.byteLength(GRAB_TINY_PNG, "base64");

function sampleGrabbedElement(
  overrides: Partial<GrabbedElementContextV1> = {},
): GrabbedElementContextV1 {
  const id = overrides.id ?? "el_card_1";
  const base: GrabbedElementContextV1 = {
    version: GRABBED_ELEMENT_SCHEMA_VERSION,
    id,
    label: "<PricingCard />",
    framework: "react",
    componentName: "PricingCard",
    tagName: "article",
    selector: "section.pricing > article.card",
    htmlSnippet: '<article class="card"><h2>Pro</h2></article>',
    boundingBox: { x: 24, y: 120, width: 320, height: 240 },
    pageUrl: "http://localhost:3000/pricing",
    thumbnailAttachmentId: grabbedElementThumbnailId(id),
    capturedAt: 1_700_000_000_000,
    ...overrides,
  };
  if (base.thumbnailAttachmentId === undefined) delete base.thumbnailAttachmentId;
  return base;
}

test("grabbedElements round-trip across createWithFirstMessage, append, restart, fork, export, title policy, and renderer projection", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-chat-grab-");
  const store = createChatStore(async () => directory);

  const firstElement = sampleGrabbedElement({ id: "el_first", thumbnailAttachmentId: undefined });
  const created = await store.createWithFirstMessage({
    id: "22222222-2222-4222-8222-222222222222",
    workspaceId: "workspace-1",
    turnId: "turn-1",
    fingerprint: "fp-1",
    message: {
      id: "msg-1",
      content: "",
      grabbedElements: [firstElement],
    },
    assertCurrent: () => undefined,
  });
  assert.equal(created.title, "Element: <PricingCard />");
  assert.deepEqual(created.messages[0]?.grabbedElements, [firstElement]);

  const secondElement = sampleGrabbedElement({ id: "el_second", label: "<HeroCta />" });
  const thumbAttachment = {
    id: grabbedElementThumbnailId("el_second"),
    name: "HeroCta.png",
    mimeType: "image/png",
    kind: "image" as const,
    size: GRAB_TINY_PNG_BYTES,
    data: GRAB_TINY_PNG,
  };
  await store.appendMessage(created.id, {
    role: "assistant",
    content: "Looks good.",
    grabbedElements: [secondElement],
  } as never);
  await store.appendMessage(created.id, {
    role: "user",
    content: "Adjust padding",
    attachments: [thumbAttachment],
    grabbedElements: [secondElement],
  });

  // Cold restart preserves user grabbedElements, strips assistant grabbedElements, and keeps thumbnail hashes.
  const reopened = createChatStore(async () => directory);
  const loaded = await reopened.get(created.id);
  assert.ok(loaded);
  assert.deepEqual(loaded.messages[0]?.grabbedElements, [firstElement]);
  assert.equal(loaded.messages[1]?.grabbedElements, undefined);
  assert.deepEqual(loaded.messages[2]?.grabbedElements, [secondElement]);

  // Renderer projection preserves grabbedElements and turns stored thumbnail into aiden-attachment:// URL.
  const withRefs = await reopened.getWithImageReferences(created.id);
  const forRenderer = chatForRenderer(withRefs);
  assert.deepEqual(forRenderer?.messages[2]?.grabbedElements, [secondElement]);
  assert.match(
    forRenderer?.messages[2]?.attachments?.[0]?.url ?? "",
    /^aiden-attachment:\/\/image\//u,
  );

  // Copy/fork preserves grabbedElements on user messages.
  const copied = await reopened.copyVisibleHistory({ sourceChatId: created.id });
  assert.deepEqual(copied.messages[0]?.grabbedElements, [firstElement]);
  assert.equal(copied.messages[1]?.grabbedElements, undefined);
  assert.deepEqual(copied.messages[2]?.grabbedElements, [secondElement]);

  // Export preserves grabbedElements and strips thumbnailAttachmentId when image bytes are unavailable.
  const exported = projectAidenChatExport(loaded);
  assert.deepEqual(exported.chat.messages[0]?.grabbedElements, [firstElement]);
  assert.deepEqual(exported.chat.messages[2]?.grabbedElements, [secondElement]);
  const exportedMissingThumb = projectAidenChatExport({
    ...loaded,
    messages: [
      {
        ...loaded.messages[2]!,
        attachments: [{ ...thumbAttachment, data: undefined, sha256: "b".repeat(64) }],
      },
    ],
  });
  assert.equal(
    exportedMissingThumb.chat.messages[0]?.grabbedElements?.[0]?.thumbnailAttachmentId,
    undefined,
  );

  // Title policy seeds from grabbed element and avoids grab-thumb_* filename noise.
  assert.equal(
    deriveChatTitleSeed({
      content: "",
      attachments: [thumbAttachment],
      grabbedElements: [secondElement],
    }),
    "Element: <HeroCta />",
  );
  const titlePrompt = buildChatTitlePrompt({
    content: "Tighten spacing",
    attachments: [thumbAttachment],
    grabbedElements: [secondElement],
  });
  assert.match(titlePrompt, /- Element: <HeroCta \/>/u);
  assert.doesNotMatch(titlePrompt, /HeroCta\.png/u);
  const renamePrompt = buildChatRenamePrompt(loaded.messages);
  assert.match(renamePrompt, /Element: <PricingCard \/>/u);
  assert.match(renamePrompt, /Element: <HeroCta \/>/u);
  assert.doesNotMatch(renamePrompt, /Image: HeroCta\.png/u);

  // Corrupt entry on disk is dropped leniently on readChat without losing valid siblings.
  const file = path.join(directory, `${created.id}.json`);
  const raw = JSON.parse(await fs.readFile(file, "utf8")) as {
    messages: Array<Record<string, unknown>>;
  };
  raw.messages[0]!.grabbedElements = [{ broken: true }, firstElement];
  await fs.writeFile(file, JSON.stringify(raw));
  const recovered = await createChatStore(async () => directory).get(created.id);
  assert.deepEqual(recovered?.messages[0]?.grabbedElements, [firstElement]);
  const projected = projectVisibleChatMessage(raw.messages[0]);
  assert.deepEqual(projected?.grabbedElements, [firstElement]);
});

test("first-message committer reports browser_grab_sent once on commit and not on replay", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const directory = await temporaryDirectory(t, "aiden-first-grab-");
  const store = createChatStore(async () => directory);
  const turns = new ChatTurnAdmission();
  const workspaces = new WorkspaceOperationRegistry();
  const owner = {
    documentId: "doc-grab-1",
    isDestroyed: () => false,
    onInvalidated: () => () => undefined,
  };
  const commit = createFirstMessageCommitter({
    store,
    beginTurn: (chatId, turnId, ownerId) => turns.tryBegin(chatId, turnId, ownerId, false),
    requiresReconciliation: (ownerId) => turns.requiresAppendReconciliation(ownerId),
    markReconciliation: (ownerId) => turns.markAppendReconciliationRequired(ownerId),
    clearReconciliation: (ownerId) => turns.clearAppendReconciliationRequired(ownerId),
    admitWorkspace: (workspaceId, document) =>
      admitOwnedWorkspaceOperation(workspaces, document, workspaceId),
    getWorkspace: async () => ({}),
    resolveSkill: async () => {
      throw new Error("Skill unavailable");
    },
  });

  const element = sampleGrabbedElement({ id: "el_analytics" });
  const parsed = parseChatFirstMessage({
    draftId: "33333333-3333-4333-8333-333333333333",
    workspaceId: "workspace-1",
    providerId: "openai",
    model: "test-model",
    turnId: "turn-grab-analytics",
    message: {
      role: "user",
      content: "",
      attachments: [
        {
          id: grabbedElementThumbnailId("el_analytics"),
          name: "PricingCard.png",
          mimeType: "image/png",
          kind: "image",
          size: GRAB_TINY_PNG_BYTES,
          data: GRAB_TINY_PNG,
        },
      ],
      grabbedElements: [element],
    },
  });

  const committed = await commit(parsed, owner);
  assert.deepEqual(committed.messages[0]?.grabbedElements, [element]);
  assert.deepEqual(sent, [
    { event: "chat_created", props: { workspace_kind: "folder" } },
    { event: "browser_grab_sent", props: { count_bucket: "1", with_screenshot: true } },
  ]);

  // Replay confirms delivery without double-counting analytics.
  turns.releaseMatching(committed.id, parsed.turnId, owner.documentId);
  await commit(parsed, owner);
  assert.equal(sent.length, 2);
});

test("an in-chat task run on another model leaves the chat's own model unchanged", async (t) => {
  const store = await testStore(t);
  const taskModel = { providerId: "task-provider", model: "task-model" };
  const chosen = await store.create({
    workspaceId: "workspace",
    providerId: "person-provider",
    model: "person-model",
  });
  const unset = await store.create({ workspaceId: "workspace" });
  for (const chat of [chosen, unset]) {
    // What a scheduled run saves in the chat it was made in: its notice prompt,
    // guidance the person queued while it ran, and the answer.
    await store.appendMessage(
      chat.id,
      { role: "user", content: "Scheduled task prompt" },
      { expectedWorkspaceId: "workspace" },
    );
    await store.appendMessage(
      chat.id,
      { role: "user", content: "Queued guidance", model: taskModel.model },
      { ...generationModelMeta(taskModel, true), expectedWorkspaceId: "workspace" },
    );
    await store.appendMessage(
      chat.id,
      { role: "assistant", content: "Task answer", model: taskModel.model },
      { ...generationModelMeta(taskModel, true), expectedWorkspaceId: "workspace" },
    );
  }
  const afterChosen = await store.get(chosen.id);
  assert.equal(afterChosen?.providerId, "person-provider");
  assert.equal(afterChosen?.model, "person-model");
  const afterUnset = await store.get(unset.id);
  assert.equal(afterUnset?.providerId, undefined);
  assert.equal(afterUnset?.model, undefined);
  // The answer still says which model wrote it.
  assert.equal(afterChosen?.messages[afterChosen.messages.length - 1]?.model, "task-model");

  // An ordinary turn keeps the chat on the model it answered with.
  await store.appendMessage(
    chosen.id,
    { role: "assistant", content: "Chat answer" },
    {
      ...generationModelMeta({ providerId: "other-provider", model: "other-model" }, false),
      expectedWorkspaceId: "workspace",
    },
  );
  assert.equal((await store.get(chosen.id))?.model, "other-model");
});

test("a started chat keeps who started it across a restart, and a damaged record drops only that", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-started-by-store-");
  const store = createChatStore(async () => directory);
  const startedBy = { version: 1 as const, kind: "chat" as const, chatId: "lead-1", at: 1_000 };
  const child = await store.create({
    workspaceId: "workspace-1",
    title: "Run the tests",
    startedBy,
  });
  const plain = await store.create({ workspaceId: "workspace-1" });
  const byBot = {
    version: 1 as const,
    kind: "bot" as const,
    botId: "bot-cos",
    chatId: "bot-chat-1",
    at: 2_000,
  };
  const botStarted = await store.create({
    workspaceId: "workspace-1",
    title: "Fix the review job",
    startedBy: byBot,
  });
  await assert.rejects(
    store.create({ workspaceId: "workspace-1", startedBy: { ...startedBy, kind: "app" } as never }),
  );
  // A Bot record must name its Bot; a chat record must not.
  await assert.rejects(
    store.create({ workspaceId: "workspace-1", startedBy: { ...startedBy, kind: "bot" } as never }),
  );
  await assert.rejects(
    store.create({
      workspaceId: "workspace-1",
      startedBy: { ...startedBy, botId: "bot-cos" } as never,
    }),
  );

  const restarted = createChatStore(async () => directory);
  assert.deepEqual((await restarted.get(child.id))?.startedBy, startedBy);
  assert.deepEqual((await restarted.getMeta(child.id))?.startedBy, startedBy);
  assert.equal("startedBy" in (await restarted.get(plain.id))!, false);
  assert.deepEqual((await restarted.getMeta(botStarted.id))?.startedBy, byBot);

  const file = path.join(directory, `${child.id}.json`);
  const payload = JSON.parse(await fs.readFile(file, "utf-8")) as Record<string, unknown>;
  payload.startedBy = { version: 1, kind: "chat", chatId: "../escape", at: 1_000, extra: true };
  await fs.writeFile(file, JSON.stringify(payload), "utf-8");
  const damaged = await createChatStore(async () => directory).get(child.id);
  assert.equal(damaged?.title, "Run the tests");
  assert.equal("startedBy" in damaged!, false);

  // A Bot record whose Bot id is damaged is dropped too, never read as a chat's.
  const botFile = path.join(directory, `${botStarted.id}.json`);
  const botPayload = JSON.parse(await fs.readFile(botFile, "utf-8")) as Record<string, unknown>;
  botPayload.startedBy = { ...byBot, botId: "../escape" };
  await fs.writeFile(botFile, JSON.stringify(botPayload), "utf-8");
  const damagedBot = await createChatStore(async () => directory).get(botStarted.id);
  assert.equal(damagedBot?.title, "Fix the review job");
  assert.equal("startedBy" in damagedBot!, false);
});

test("a turn's thinking level is saved in the same write as its message, survives restart, and only on a regular chat with a model", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-chat-thinking-level-");
  const first = createChatStore(async () => directory);
  const chat = await first.create({
    workspaceId: "workspace",
    providerId: "openai",
    model: "model-a",
  });

  const saved = await first.appendMessage(
    chat.id,
    { role: "user", content: "Think harder" },
    {
      providerId: "openai",
      model: "model-b",
      thinkingLevel: "high",
    },
  );
  assert.equal(saved.model, "model-b");
  assert.equal(saved.thinkingLevel, "high");
  const restored = await createChatStore(async () => directory).get(chat.id);
  assert.equal(restored?.thinkingLevel, "high");
  assert.equal(restored?.messages[restored.messages.length - 1]?.content, "Think harder");

  // An invalid level writes nothing at all, not even the message.
  await assert.rejects(
    first.appendMessage(
      chat.id,
      { role: "user", content: "Never stored" },
      {
        providerId: "openai",
        model: "model-b",
        thinkingLevel: "extreme" as never,
      },
    ),
    /Invalid thinking level/u,
  );
  const afterRefusal = await createChatStore(async () => directory).get(chat.id);
  assert.equal(afterRefusal?.messages.length, 1);
  assert.equal(afterRefusal?.thinkingLevel, "high");

  // Omitted leaves the level; null clears it.
  assert.equal(
    (await first.appendMessage(chat.id, { role: "user", content: "Same" })).thinkingLevel,
    "high",
  );
  const cleared = await first.appendMessage(
    chat.id,
    { role: "user", content: "Default" },
    {
      providerId: "openai",
      model: "model-b",
      thinkingLevel: null,
    },
  );
  assert.equal("thinkingLevel" in cleared, false);

  const bot = await first.create({
    botId: "bot:level-owner",
    providerId: "openai",
    model: "model-a",
  });
  const botSaved = await first.appendMessage(
    bot.id,
    { role: "user", content: "Hi" },
    {
      providerId: "openai",
      model: "model-a",
      thinkingLevel: "high",
    },
  );
  assert.equal("thinkingLevel" in botSaved, false, "a Bot chat never takes a chat level");
});

test("chat cache returns defensive copies, invalidates on external change, and bounds to 32 chats", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-lru-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);

  const createdIds: string[] = [];
  for (let i = 0; i < 35; i++) {
    const created = await store.create({ title: `Chat ${i}` });
    await store.appendMessage(created.id, { role: "user", content: `Prompt ${i}` });
    createdIds.push(created.id);
  }

  // Caller mutations must never poison the warm LRU entry.
  const firstRead = await store.getWithImageReferences(createdIds[34]!);
  assert.ok(firstRead);
  firstRead.title = "Caller tampered";
  firstRead.messages.push({
    id: "tampered",
    role: "user",
    content: "Tampered",
    createdAt: Date.now(),
  });
  const secondRead = await store.getWithImageReferences(createdIds[34]!);
  assert.equal(secondRead?.title, "Chat 34");
  assert.equal(secondRead?.messages.length, 1);

  // An external write changing file size/mtime invalidates the cached chat.
  const targetPath = path.join(directory, `${createdIds[34]!}.json`);
  const parsed = JSON.parse(await fs.readFile(targetPath, "utf8")) as Record<string, unknown>;
  await fs.writeFile(
    targetPath,
    JSON.stringify({ ...parsed, title: "Externally edited title 34" }),
  );
  const afterExternalEdit = await store.getWithImageReferences(createdIds[34]!);
  assert.equal(afterExternalEdit?.title, "Externally edited title 34");

  // Re-reading every created chat across 35 chats evicts old entries cleanly.
  for (const id of createdIds) {
    assert.ok(await store.getWithImageReferences(id));
  }
});

test("listSummaryMetadata returns defensive copies across cached reads and refreshes on index write", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-summary-memo-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);

  const chat = await store.create({ title: "Original summary" });
  const first = await store.listSummaryMetadata();
  assert.equal(first.length, 1);
  assert.equal(first[0]?.title, "Original summary");
  first[0]!.title = "Caller mutated";

  const second = await store.listSummaryMetadata();
  assert.equal(second[0]?.title, "Original summary");

  await store.rename(chat.id, "Updated summary");
  const third = await store.listSummaryMetadata();
  assert.equal(third[0]?.title, "Updated summary");
});

test("getSummaryMetadata returns O(1) defensive copies, null for unknown IDs, and refreshes on index write", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-summary-single-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);

  const first = await store.create({ title: "First chat" });
  const second = await store.create({ title: "Second chat" });

  const hit = await store.getSummaryMetadata(first.id);
  assert.equal(hit?.title, "First chat");
  hit!.title = "Caller mutated";

  const hitAgain = await store.getSummaryMetadata(first.id);
  assert.equal(hitAgain?.title, "First chat");
  assert.equal((await store.getSummaryMetadata(second.id))?.title, "Second chat");
  assert.equal(await store.getSummaryMetadata("missing-id"), null);

  await store.rename(first.id, "Renamed first");
  assert.equal((await store.getSummaryMetadata(first.id))?.title, "Renamed first");

  await store.remove(second.id);
  assert.equal(await store.getSummaryMetadata(second.id), null);
});

test("removeTrailingUserMessage rolls back a matching trailing user prompt and preserves workspace and model", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-takeback-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);

  const created = await store.create({
    title: "New chat",
    workspaceId: "ws-keep",
    providerId: "openai",
    model: "gpt-5",
  });
  const afterAppend = await store.appendMessage(
    created.id,
    { role: "user", content: "First prompt to take back" },
    { providerId: "openai", model: "gpt-5" },
  );
  const userMessageId = afterAppend.messages[0]!.id;

  // Mismatched message ID leaves the chat unchanged.
  assert.equal(await store.removeTrailingUserMessage(created.id, "wrong-id"), null);
  assert.equal((await store.get(created.id))?.messages.length, 1);

  // Matching trailing user message is popped and written durably.
  const rolledBack = await store.removeTrailingUserMessage(created.id, userMessageId);
  assert.ok(rolledBack);
  assert.equal(rolledBack.messages.length, 0);
  assert.equal(rolledBack.workspaceId, "ws-keep");
  assert.equal(rolledBack.providerId, "openai");
  assert.equal(rolledBack.model, "gpt-5");
  assert.ok(rolledBack.updatedAt >= afterAppend.updatedAt);

  // Fresh store instance sees the durable rollback.
  const reloaded = await createChatStore(async () => directory).get(created.id);
  assert.equal(reloaded?.messages.length, 0);
  assert.equal(reloaded?.workspaceId, "ws-keep");
  assert.equal(reloaded?.model, "gpt-5");
});

test("removeTrailingUserMessage retains partial assistant replies and refuses feature-owned chats", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-chat-takeback-guard-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);

  const regular = await store.create({ title: "Partial reply" });
  const afterUser = await store.appendMessage(regular.id, { role: "user", content: "Prompt" });
  const userMessageId = afterUser.messages[0]!.id;
  await store.appendMessage(regular.id, { role: "assistant", content: "Partial answer" });

  // Once an assistant reply exists, rollback returns null and retains both messages.
  assert.equal(await store.removeTrailingUserMessage(regular.id, userMessageId), null);
  const retained = await store.get(regular.id);
  assert.equal(retained?.messages.length, 2);
  assert.equal(retained?.messages[1]?.content, "Partial answer");

  // Feature-owned chats reject renderer take-back.
  const owned = await store.create({
    title: "Design chat",
    owner: { kind: "design-project", projectId: "proj-1" },
  });
  const ownedWithUser = await store.appendMessage(owned.id, {
    role: "user",
    content: "Design prompt",
  });
  await assert.rejects(
    store.removeTrailingUserMessage(owned.id, ownedWithUser.messages[0]!.id, {
      rejectFeatureOwned: true,
    }),
    /belongs to another Aiden feature/u,
  );
  assert.equal((await store.get(owned.id))?.messages.length, 1);
});

test("removeTrailingUserMessage rolls back auto-seeded and auto-generated titles while preserving manual renames", async (t) => {
  const store = await testStore(t);

  // 1. Auto-seeded first message via appendMessage resets title and restores first-turn eligibility.
  const chat = await store.create({ workspaceId: "ws-title" });
  const titleChanges: string[] = [];
  store.onTitleChanged((chatId) => titleChanges.push(chatId));

  const seeded = await store.appendMessage(
    chat.id,
    { role: "user", content: "Draft first prompt to abort" },
    { autoTitle: true },
  );
  assert.equal(seeded.title, "Draft first prompt to abort");
  const firstId = seeded.messages[0]!.id;

  const rolledBack = await store.removeTrailingUserMessage(chat.id, firstId);
  assert.ok(rolledBack);
  assert.equal(rolledBack.messages.length, 0);
  assert.equal(rolledBack.title, "New agent");
  assert.equal(titleChanges.filter((id) => id === chat.id).length, 2);

  // Late in-flight background auto-title for the taken-back message is rejected.
  assert.equal(
    await store.replaceAutoTitle(chat.id, seeded.title, "Stale Generated Title", firstId),
    null,
  );
  assert.equal((await store.get(chat.id))?.title, "New agent");

  // Next real first prompt still satisfies default title and seeds cleanly.
  const secondFirst = await store.appendMessage(
    chat.id,
    { role: "user", content: "Real first prompt" },
    { autoTitle: true },
  );
  assert.equal(secondFirst.title, "Real first prompt");

  // 2. Background replaceAutoTitle completed before take-back also rolls back to default title.
  const autoReplaced = await store.replaceAutoTitle(
    chat.id,
    secondFirst.title,
    "Generated First Title",
    secondFirst.messages[0]!.id,
  );
  assert.equal(autoReplaced?.title, "Generated First Title");
  const rolledBackAfterAuto = await store.removeTrailingUserMessage(
    chat.id,
    secondFirst.messages[0]!.id,
  );
  assert.equal(rolledBackAfterAuto?.title, "New agent");

  // 3. First message created via createWithFirstMessage also rolls back its seeded title.
  const createdWithFirst = await store.createWithFirstMessage({
    id: "chat-first-takeback",
    workspaceId: "ws-title",
    turnId: "turn-first",
    fingerprint: "fp-first",
    message: { id: "msg-first", content: "Created draft prompt" },
    assertCurrent: () => {},
  });
  assert.equal(createdWithFirst.title, "Created draft prompt");
  const rolledBackCreated = await store.removeTrailingUserMessage(createdWithFirst.id, "msg-first");
  assert.equal(rolledBackCreated?.title, "New agent");
  assert.equal(rolledBackCreated?.messages.length, 0);

  // 4. Manual rename before take-back is preserved.
  const manualChat = await store.create({ workspaceId: "ws-title" });
  const manualPrompt = await store.appendMessage(
    manualChat.id,
    { role: "user", content: "Prompt before manual rename" },
    { autoTitle: true },
  );
  await store.rename(manualChat.id, "Custom Kept Title");
  const manualRolledBack = await store.removeTrailingUserMessage(
    manualChat.id,
    manualPrompt.messages[0]!.id,
  );
  assert.equal(manualRolledBack?.title, "Custom Kept Title");
  assert.equal(manualRolledBack?.messages.length, 0);

  // 5. Removing a later user message leaves the chat's title intact.
  const multiChat = await store.create({ workspaceId: "ws-title" });
  await store.appendMessage(
    multiChat.id,
    { role: "user", content: "Original question" },
    { autoTitle: true },
  );
  await store.appendMessage(multiChat.id, { role: "assistant", content: "Original answer" });
  const followUp = await store.appendMessage(multiChat.id, {
    role: "user",
    content: "Follow-up to take back",
  });
  const multiRolledBack = await store.removeTrailingUserMessage(
    multiChat.id,
    followUp.messages[2]!.id,
  );
  assert.equal(multiRolledBack?.title, "Original question");
  assert.equal(multiRolledBack?.messages.length, 2);
});

test("chatCache enforces configured byte budget across 10 long chats and readWithImageReferencesReadOnly avoids cloning cached chats", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-cache-bytes-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const maxBytes = 60_000;
  const store = createChatStore(async () => directory, undefined, {
    chatReadCacheMaxBytes: maxBytes,
  });

  const payloadText = "x".repeat(6_000);
  const ids: string[] = [];
  for (let i = 0; i < 10; i++) {
    const created = await store.create({ title: `Long chat ${i}` });
    await store.appendMessage(created.id, {
      id: `m-${i}`,
      role: "user",
      content: payloadText,
      createdAt: 1000 + i,
    });
    ids.push(created.id);
  }

  for (const id of ids) {
    assert.ok(await store.getWithImageReferences(id));
    const stats = store.getCacheStats();
    assert.ok(
      stats.bytes <= maxBytes,
      `chatCache retained ${stats.bytes} bytes which exceeds maxBytes=${maxBytes}`,
    );
  }
  assert.ok(
    store.getCacheStats().entries < 10,
    "byte budget evicted earlier chats well below the 32-entry count limit",
  );

  // Verify readWithImageReferencesReadOnly reuses the exact cached object without structuredClone.
  const hotId = ids[ids.length - 1]!;
  let ref1: unknown = null;
  let ref2: unknown = null;
  await store.readWithImageReferencesReadOnly(hotId, (chat) => {
    ref1 = chat;
  });
  await store.readWithImageReferencesReadOnly(hotId, (chat) => {
    ref2 = chat;
  });
  assert.ok(ref1 !== null);
  assert.equal(ref1, ref2, "readWithImageReferencesReadOnly avoids structuredClone on cache hits");
});

test("readChatWindowForRenderer and searchChatForRenderer slice and search a 1,000-message chat without mapping the full transcript", async (t) => {
  const { readChatWindowForRenderer, searchChatForRenderer } = await import("./chat-read.js");
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-window-1000-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const store = createChatStore(async () => directory);

  const created = await store.create({ title: "1000-turn chat" });
  const chatPath = path.join(directory, `${created.id}.json`);
  const raw = JSON.parse(await fs.readFile(chatPath, "utf8")) as Record<string, unknown>;
  const messages = Array.from({ length: 1_000 }, (_, i) => ({
    id: `msg-${i}`,
    role: i % 2 === 0 ? "user" : "assistant",
    content: i === 12 ? "Early turn contains NEEDLE_ALPHA token" : `Turn ${i} body`,
    createdAt: 10_000 + i,
  }));
  await fs.writeFile(chatPath, JSON.stringify({ ...raw, updatedAt: 20_000, messages }));

  const deps = {
    chatStore: store,
    llmClient: {
      isChatOwnedByInactiveRenderer: () => false,
      isChatBusy: () => false,
      waitForChatIdle: async () => true,
      drainPostTurnSettlement: async () => undefined,
    },
    displayImageArtifactStore: {
      availability: () => ({ available: true as const }),
      hasPending: async () => false,
    },
    generativeUiArtifactStore: {
      availability: () => ({ available: true as const }),
      hasPending: async () => false,
    },
  };

  // Initial newest window returns at most 50 messages (950..999).
  const newest = await readChatWindowForRenderer(deps, created.id);
  assert.equal(newest.chat?.messages.length, 50);
  assert.equal(newest.chat?.messages[0]?.id, "msg-950");
  assert.equal(newest.chat?.messages[49]?.id, "msg-999");
  assert.equal(newest.hasOlder, true);
  assert.equal(newest.hasNewer, false);
  assert.equal(newest.totalMessageCount, 1_000);

  // Page older with before cursor -> 900..949.
  const older = await readChatWindowForRenderer(deps, created.id, {
    before: "msg-950",
    limit: 50,
  });
  assert.equal(older.chat?.messages.length, 50);
  assert.equal(older.chat?.messages[0]?.id, "msg-900");
  assert.equal(older.chat?.messages[49]?.id, "msg-949");
  assert.equal(older.hasOlder, true);
  assert.equal(older.hasNewer, true);

  // Page newer with after cursor -> 950..999.
  const newer = await readChatWindowForRenderer(deps, created.id, {
    after: "msg-949",
    limit: 50,
  });
  assert.equal(newer.chat?.messages.length, 50);
  assert.equal(newer.chat?.messages[0]?.id, "msg-950");
  assert.equal(newer.hasNewer, false);

  // Edge oldest (Home jump) -> 0..49.
  const oldest = await readChatWindowForRenderer(deps, created.id, { edge: "oldest", limit: 50 });
  assert.equal(oldest.chat?.messages.length, 50);
  assert.equal(oldest.chat?.messages[0]?.id, "msg-0");
  assert.equal(oldest.hasOlder, false);
  assert.equal(oldest.hasNewer, true);

  // Search finds unloaded match in msg-12, then around cursor loads window containing msg-12.
  const search = await searchChatForRenderer({ chatStore: store }, created.id, "needle_alpha");
  assert.equal(search.totalMatches, 1);
  assert.equal(search.truncated, false);
  assert.deepEqual(search.matches, [
    { messageId: "msg-12", messageIndex: 12, matchIndexInMessage: 0 },
  ]);

  const jumped = await readChatWindowForRenderer(deps, created.id, {
    around: "msg-12",
    limit: 50,
  });
  assert.equal(jumped.chat?.messages.length, 50);
  assert.ok(jumped.chat?.messages.some((m) => m.id === "msg-12"));
  assert.equal(jumped.cursorFound, true);

  // Unknown cursors must report cursorFound=false without falsely claiming end-of-history.
  const unknownBefore = await readChatWindowForRenderer(deps, created.id, {
    before: "nonexistent-msg",
    limit: 50,
  });
  assert.equal(unknownBefore.cursorFound, false);
  assert.equal(unknownBefore.hasOlder, true);
  assert.equal(unknownBefore.chat?.messages.length, 0);

  const unknownAfter = await readChatWindowForRenderer(deps, created.id, {
    after: "nonexistent-msg",
    limit: 50,
  });
  assert.equal(unknownAfter.cursorFound, false);
  assert.equal(unknownAfter.hasNewer, true);
  assert.equal(unknownAfter.chat?.messages.length, 0);

  const unknownAround = await readChatWindowForRenderer(deps, created.id, {
    around: "nonexistent-msg",
    limit: 50,
  });
  assert.equal(unknownAround.cursorFound, false);
  assert.equal(unknownAround.chat?.messages.length, 50);

  // Actual boundary cursors report cursorFound=true and honest edge flags.
  const atOldest = await readChatWindowForRenderer(deps, created.id, {
    before: "msg-0",
    limit: 50,
  });
  assert.equal(atOldest.cursorFound, true);
  assert.equal(atOldest.hasOlder, false);

  const atNewest = await readChatWindowForRenderer(deps, created.id, {
    after: "msg-999",
    limit: 50,
  });
  assert.equal(atNewest.cursorFound, true);
  assert.equal(atNewest.hasNewer, false);
});

test("estimateChatBytes accounts for pi payloads and chatCache retains a single hot oversized chat until evicted", async (t) => {
  const { estimateChatBytes } = await import("./chat-store-core.js");
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-cache-oversized-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const maxBytes = 40_000;
  const store = createChatStore(async () => directory, undefined, {
    chatReadCacheMaxBytes: maxBytes,
  });

  // Large `pi` payload must be counted accurately rather than as a flat 512 bytes.
  const heavyChat = await store.create({ title: "Oversized pi chat" });
  await store.appendMessage(heavyChat.id, {
    id: "m-pi",
    role: "assistant",
    content: "Short reply",
    createdAt: 1000,
    pi: {
      role: "assistant",
      content: [{ type: "text", text: "z".repeat(30_000) }],
      api: "anthropic-messages",
      provider: "anthropic",
      model: "claude-test",
      usage: {
        input: 8,
        output: 4,
        cacheRead: 0,
        cacheWrite: 0,
        totalTokens: 12,
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
      },
      stopReason: "stop",
      timestamp: 1000,
    },
  });

  const loadedHeavy = await store.getWithImageReferences(heavyChat.id);
  assert.ok(loadedHeavy);
  const estimated = estimateChatBytes(loadedHeavy);
  assert.ok(
    estimated > 60_000,
    `estimateChatBytes should include 30k-char pi payload (got ${estimated})`,
  );

  // Single hot oversized chat (> maxBytes, <= 4x maxBytes) stays cached across read-only reads.
  let ref1: unknown = null;
  let ref2: unknown = null;
  await store.readWithImageReferencesReadOnly(heavyChat.id, (chat) => {
    ref1 = chat;
  });
  await store.readWithImageReferencesReadOnly(heavyChat.id, (chat) => {
    ref2 = chat;
  });
  assert.ok(ref1 !== null);
  assert.equal(ref1, ref2, "oversized hot chat is cached across repeated read-only slices");
  assert.equal(store.getCacheStats().entries, 1);

  // Loading another normal chat immediately evicts the oversized chat and restores <= maxBytes.
  const smallChat = await store.create({ title: "Small chat" });
  await store.appendMessage(smallChat.id, {
    id: "m-small",
    role: "user",
    content: "hello",
    createdAt: 2000,
  });
  assert.ok(await store.getWithImageReferences(smallChat.id));
  const stats = store.getCacheStats();
  assert.ok(
    stats.bytes <= maxBytes,
    `normal chat load should evict oversized entry (bytes=${stats.bytes}, maxBytes=${maxBytes})`,
  );
  assert.equal(stats.entries, 1);
});

test("searchChatMessages aligns with visible rendered text and enforces query/scan bounds", async () => {
  const { MAX_CHAT_SEARCH_QUERY_CHARS, searchChatMessages } =
    await import("./visible-chat-projection.js");
  const chat = {
    id: "search-vis",
    title: "Search",
    createdAt: 1,
    updatedAt: 2,
    messages: [
      {
        id: "m-1",
        role: "assistant" as const,
        content:
          "Read [docs](https://example.com/secret-needle) and **visible needle** and `code needle`.",
        reasoning: "Hidden collapsed reasoning mentions secret-needle and visible needle.",
        createdAt: 1,
      },
      {
        id: "m-2",
        role: "user" as const,
        content: "User text with https://example.com/secret-needle verbatim",
        createdAt: 2,
      },
    ],
  };

  // Hidden reasoning and assistant Markdown link URLs are not counted.
  const secretResult = searchChatMessages(chat, "secret-needle");
  assert.equal(secretResult.totalMatches, 1);
  assert.equal(secretResult.matches[0]?.messageId, "m-2");

  // Visible assistant prose + inline code both match without counting collapsed reasoning.
  const visibleResult = searchChatMessages(chat, "needle");
  assert.equal(visibleResult.totalMatches, 3, "2 visible in assistant + 1 in user");

  // Query exceeding MAX_CHAT_SEARCH_QUERY_CHARS returns empty without scanning.
  const oversizedQuery = "a".repeat(MAX_CHAT_SEARCH_QUERY_CHARS + 1);
  assert.equal(searchChatMessages(chat, oversizedQuery).totalMatches, 0);

  // Small scan budget stops early and sets truncated=true.
  const bounded = searchChatMessages(chat, "needle", 100, 10);
  assert.equal(bounded.truncated, true);
  assert.equal(bounded.totalMatches, 0);
});

test("coalesced index.json writes batch rapid appendMessage calls, retain pending markers until flush, and recover on crash", async (t) => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-coalesced-index-"));
  t.after(() => fs.rm(directory, { recursive: true, force: true }));

  const store = createChatStore(async () => directory, undefined, { indexFlushDelayMs: 500 });
  const chat = await store.create({ title: "Coalesced chat" });

  // Rapid appends coalesce index.json writes while keeping per-chat files durable.
  await store.appendMessage(chat.id, { role: "user", content: "First prompt" });
  await store.appendMessage(chat.id, { role: "assistant", content: "First reply" });
  await store.appendMessage(chat.id, { role: "user", content: "Second prompt" });

  // Pending transaction marker must still be on disk until the coalesced index flush commits.
  const entriesBeforeFlush = await fs.readdir(directory);
  assert.ok(
    entriesBeforeFlush.includes(`.chat-transaction.${chat.id}.pending`),
    "pending marker must stay on disk before index.json is flushed",
  );

  // In-memory metadata queries must still reflect the latest appended messages immediately.
  const metasBeforeFlush = await store.list();
  assert.equal(metasBeforeFlush.length, 1);
  assert.equal(metasBeforeFlush[0]?.id, chat.id);
  assert.equal(metasBeforeFlush[0]?.lastAssistantSequence, 1);

  // Simulate crash recovery before the coalesced flush runs: a fresh store reconciles the
  // pending marker and rebuilds index.json from the durable per-chat JSON file.
  const crashedCopy = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-coalesced-crash-"));
  t.after(() => fs.rm(crashedCopy, { recursive: true, force: true }));
  await fs.cp(directory, crashedCopy, { recursive: true });
  const recoveredStore = createChatStore(async () => crashedCopy);
  const recoveredMetas = await recoveredStore.list();
  assert.equal(recoveredMetas.length, 1);
  assert.equal(recoveredMetas[0]?.lastAssistantSequence, 1);
  const recoveredEntries = await fs.readdir(crashedCopy);
  assert.equal(recoveredEntries.includes(`.chat-transaction.${chat.id}.pending`), false);
  const recoveredIndex = JSON.parse(
    await fs.readFile(path.join(crashedCopy, "index.json"), "utf8"),
  ) as Array<{ id: string; lastAssistantSequence?: number }>;
  assert.equal(recoveredIndex.length, 1);
  assert.equal(recoveredIndex[0]?.lastAssistantSequence, 1);

  // Explicit flushIndex() writes index.json and clears the pending marker immediately.
  await store.flushIndex();
  const entriesAfterFlush = await fs.readdir(directory);
  assert.equal(entriesAfterFlush.includes(`.chat-transaction.${chat.id}.pending`), false);
  const flushedIndex = JSON.parse(
    await fs.readFile(path.join(directory, "index.json"), "utf8"),
  ) as Array<{ id: string; lastAssistantSequence?: number }>;
  assert.equal(flushedIndex[0]?.lastAssistantSequence, 1);
});

test("deferStartupIndexVerification loads a clean index.json in 1 file read without parsing transcripts", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-deferred-startup-clean-");
  const writer = createChatStore(async () => directory);
  const created = [];
  for (let i = 0; i < 12; i += 1) {
    const chat = await writer.create({
      title: `Conversation ${i}`,
      workspaceId: i % 2 === 0 ? "ws-a" : "ws-b",
      providerId: "anthropic",
      model: "claude-sonnet-4-6",
    });
    await writer.appendMessage(chat.id, { role: "user", content: `Prompt ${i}` });
    await writer.appendMessage(chat.id, { role: "assistant", content: `Reply ${i}` });
    created.push(chat);
  }
  const eagerExpected = await createChatStore(async () => directory).list();

  const filesRead: string[] = [];
  const cold = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
    readFile: async (target) => {
      filesRead.push(path.basename(target));
      return fs.readFile(target, "utf8");
    },
  });

  const listed = await cold.list();
  assert.deepEqual(filesRead, ["index.json"]);
  assert.deepEqual(listed, eagerExpected);

  // Subsequent list, listRegular, and getMeta read zero transcript files.
  const regular = await cold.listRegular("ws-a");
  assert.equal(regular.length, 6);
  const meta = await cold.getMeta(created[3]!.id);
  assert.equal(meta?.title, "Conversation 3");
  assert.deepEqual(filesRead, ["index.json"]);

  // Writes after deferred startup touch only the mutated chat transcript.
  await cold.appendMessage(created[0]!.id, { role: "user", content: "Follow-up" });
  assert.deepEqual(filesRead, ["index.json", `${created[0]!.id}.json`]);
  assert.equal((await cold.getMeta(created[0]!.id))?.preview, "Follow-up");
});

test("deferStartupIndexVerification still recovers corrupt, missing, and duplicate-id indexes", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-deferred-startup-corrupt-");
  const writer = createChatStore(async () => directory);
  const first = await writer.create({ title: "First survivor", workspaceId: "ws-1" });
  const second = await writer.create({ title: "Second survivor", workspaceId: "ws-2" });

  // 1. Corrupt index.json triggers quarantine + full recovery.
  await fs.writeFile(path.join(directory, "index.json"), '[{"id":"broken"', "utf8");
  const fromCorrupt = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
  });
  const recoveredCorrupt = await fromCorrupt.list();
  assert.deepEqual(new Set(recoveredCorrupt.map((m) => m.id)), new Set([first.id, second.id]));
  assert.equal(
    (await fs.readdir(directory)).some((entry) => /^\.index\.json\..+\.corrupt$/u.test(entry)),
    true,
  );

  // 2. Missing index.json triggers full recovery.
  await fs.rm(path.join(directory, "index.json"));
  const fromMissing = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
  });
  const recoveredMissing = await fromMissing.list();
  assert.deepEqual(new Set(recoveredMissing.map((m) => m.id)), new Set([first.id, second.id]));

  // 3. Duplicate IDs in index.json trigger full canonical binding and deduplication.
  const indexRaw = JSON.parse(
    await fs.readFile(path.join(directory, "index.json"), "utf8"),
  ) as Array<Record<string, unknown>>;
  await fs.writeFile(
    path.join(directory, "index.json"),
    JSON.stringify([indexRaw[0], indexRaw[0], indexRaw[1]]),
    "utf8",
  );
  const fromDup = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
  });
  const deduplicated = await fromDup.list();
  assert.equal(deduplicated.length, 2);
  assert.equal(
    (JSON.parse(await fs.readFile(path.join(directory, "index.json"), "utf8")) as unknown[]).length,
    2,
  );
});

test("deferStartupIndexVerification reconciles pending transactions by reading only the pending chat", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-deferred-startup-tx-");
  const writer = createChatStore(async () => directory, undefined, { indexFlushDelayMs: 60_000 });
  const chats = [];
  for (let i = 0; i < 15; i += 1) {
    chats.push(await writer.create({ title: `Chat ${i}` }));
  }
  // Pending coalesced append leaves a durable .chat-transaction.<id>.pending marker
  // while leaving the other 14 chat files and their persisted index fileStamps intact.
  const target = chats[7]!;
  await writer.appendMessage(target.id, { role: "user", content: "Pending question" });
  await writer.appendMessage(target.id, { role: "assistant", content: "Pending answer" });

  // Simulate restart directly over the same directory before writer's coalesced flush runs.
  const filesRead: string[] = [];
  const restarted = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
    readFile: async (file) => {
      filesRead.push(path.basename(file));
      return fs.readFile(file, "utf8");
    },
  });

  const listed = await restarted.list();
  assert.equal(listed.length, 15);
  const reconciled = listed.find((m) => m.id === target.id);
  assert.equal(reconciled?.preview, "Pending answer");
  assert.equal(reconciled?.lastAssistantSequence, 1);
  // Only index.json and the single pending chat transcript were read.
  assert.deepEqual(filesRead, ["index.json", `${target.id}.json`]);
  assert.equal(
    (await fs.readdir(directory)).includes(`.chat-transaction.${target.id}.pending`),
    false,
  );
});

test("deferStartupIndexVerification catches missing-file ghosts, non-file payloads, and legacy rows at startup", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-deferred-startup-ghosts-");
  const writer = createChatStore(async () => directory);
  const ghost = await writer.create({ title: "Deleted ghost" });
  const survivor = await writer.create({ title: "Survivor", workspaceId: "ws-keep" });

  // 1. Deleted payload file leaves an index ghost -> single readdir/stat catches it immediately.
  await fs.rm(path.join(directory, `${ghost.id}.json`));
  const afterGhost = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
  });
  assert.deepEqual(
    (await afterGhost.list()).map((m) => m.id),
    [survivor.id],
  );
  assert.equal(
    (JSON.parse(await fs.readFile(path.join(directory, "index.json"), "utf8")) as unknown[]).length,
    1,
  );

  // 2. Payload replaced with a directory -> catches non-file and surfaces EISDIR.
  const payloadPath = path.join(directory, `${survivor.id}.json`);
  const savedPayload = await fs.readFile(payloadPath, "utf8");
  await fs.rm(payloadPath);
  await fs.mkdir(payloadPath);
  const withDir = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
  });
  await assert.rejects(withDir.list(), (error: unknown) => {
    return (error as NodeJS.ErrnoException).code === "EISDIR";
  });
  await fs.rm(payloadPath, { recursive: true });
  await fs.writeFile(payloadPath, savedPayload, "utf8");

  // 3. Legacy providerId triggers migration and persists updated providerId.
  const rawPayload = JSON.parse(savedPayload) as Record<string, unknown>;
  rawPayload.providerId = "gemini";
  await fs.writeFile(payloadPath, JSON.stringify(rawPayload), "utf8");
  const rawIndex = JSON.parse(
    await fs.readFile(path.join(directory, "index.json"), "utf8"),
  ) as Array<Record<string, unknown>>;
  rawIndex[0]!.providerId = "gemini";
  await fs.writeFile(path.join(directory, "index.json"), JSON.stringify(rawIndex), "utf8");

  const migratedStore = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
  });
  assert.equal((await migratedStore.list())[0]?.providerId, "google");
  assert.equal(
    (
      JSON.parse(await fs.readFile(payloadPath, "utf8")) as {
        providerId?: string;
      }
    ).providerId,
    "google",
  );

  // 4. Legacy index entry missing summaryRevision falls back to canonical binding and upgrades index.json.
  const legacyIndex = JSON.parse(
    await fs.readFile(path.join(directory, "index.json"), "utf8"),
  ) as Array<Record<string, unknown>>;
  delete legacyIndex[0]!.summaryRevision;
  await fs.writeFile(path.join(directory, "index.json"), JSON.stringify(legacyIndex), "utf8");
  const upgradedStore = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
  });
  const upgraded = await upgradedStore.list();
  assert.ok(upgraded[0]?.summaryRevision);
});

test("deferStartupIndexVerification reconciles pre-startup payload drift via fileStamp and self-heals post-startup drift on get(), index edits, and verifyIndex()", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-deferred-startup-external-edits-");
  const writer = createChatStore(async () => directory);
  const edited = await writer.create({ title: "Original title", workspaceId: "ws-1" });
  const botDrifted = await writer.create({
    title: "Bot original",
    workspaceId: "ws-1",
    botId: "bot-alpha",
  });
  const mismatched = await writer.create({ title: "Will mismatch", workspaceId: "ws-1" });
  const corrupt = await writer.create({ title: "Will corrupt", workspaceId: "ws-1" });
  const untouched = await writer.create({ title: "Untouched", workspaceId: "ws-1" });

  // Externally mutate payloads in-place BEFORE startup (same filenames, valid index.json).
  const editedPath = path.join(directory, `${edited.id}.json`);
  const editedRaw = JSON.parse(await fs.readFile(editedPath, "utf8")) as Record<string, unknown>;
  await fs.writeFile(
    editedPath,
    JSON.stringify({ ...editedRaw, title: "Externally updated title", workspaceId: "ws-2" }),
    "utf8",
  );

  const botPath = path.join(directory, `${botDrifted.id}.json`);
  const botRaw = JSON.parse(await fs.readFile(botPath, "utf8")) as Record<string, unknown>;
  await fs.writeFile(
    botPath,
    JSON.stringify({ ...botRaw, title: "Bot renamed", botId: "bot-beta" }),
    "utf8",
  );

  const mismatchedPath = path.join(directory, `${mismatched.id}.json`);
  const mismatchedRaw = JSON.parse(await fs.readFile(mismatchedPath, "utf8")) as Record<
    string,
    unknown
  >;
  await fs.writeFile(
    mismatchedPath,
    JSON.stringify({ ...mismatchedRaw, id: "different-chat-id" }),
    "utf8",
  );

  const corruptPath = path.join(directory, `${corrupt.id}.json`);
  await fs.writeFile(corruptPath, "{not valid json", "utf8");

  const startupReads: string[] = [];
  const store = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
    readFile: async (target) => {
      startupReads.push(path.basename(target));
      return fs.readFile(target, "utf8");
    },
  });

  // Cold list() immediately catches all 4 mutated payloads via per-chat fileStamp mismatch
  // WITHOUT reading the untouched chat transcript!
  const coldListed = await store.list();
  assert.equal(coldListed.length, 3);
  assert.equal(coldListed.find((m) => m.id === edited.id)?.title, "Externally updated title");
  assert.equal(coldListed.find((m) => m.id === edited.id)?.workspaceId, "ws-2");
  assert.equal(coldListed.find((m) => m.id === botDrifted.id)?.title, "Bot renamed");
  assert.equal(coldListed.find((m) => m.id === botDrifted.id)?.botId, "bot-beta");
  assert.equal(
    coldListed.find((m) => m.id === mismatched.id),
    undefined,
  );
  assert.equal(
    coldListed.find((m) => m.id === corrupt.id),
    undefined,
  );
  assert.equal(await store.quarantinedPayloadCount(), 1);
  assert.equal(
    startupReads.includes(`${untouched.id}.json`),
    false,
    "clean sibling chat must not be read during per-chat stamp reconciliation",
  );

  // Post-startup external in-place edits while running still self-heal lazily on get().
  const removedEvents: string[] = [];
  store.onChatRemoved((id) => removedEvents.push(id));

  const untouchedPath = path.join(directory, `${untouched.id}.json`);
  const untouchedRaw = JSON.parse(await fs.readFile(untouchedPath, "utf8")) as Record<
    string,
    unknown
  >;
  await fs.writeFile(
    untouchedPath,
    JSON.stringify({ ...untouchedRaw, title: "Live edited title", workspaceId: "ws-3" }),
    "utf8",
  );
  const liveLoaded = await store.get(untouched.id);
  assert.equal(liveLoaded?.title, "Live edited title");
  assert.equal(liveLoaded?.workspaceId, "ws-3");
  assert.equal((await store.getMeta(untouched.id))?.title, "Live edited title");
  assert.equal((await store.getMeta(untouched.id))?.workspaceId, "ws-3");

  // External deletion while running self-heals on get() and notifies onChatRemoved.
  await fs.rm(editedPath);
  assert.equal(await store.get(edited.id), null);
  assert.equal(await store.getMeta(edited.id), null);
  assert.ok(removedEvents.includes(edited.id));

  // External edit to index.json while running forces full canonical binding on next list().
  const staleIndex = JSON.parse(
    await fs.readFile(path.join(directory, "index.json"), "utf8"),
  ) as Array<Record<string, unknown>>;
  for (const row of staleIndex) {
    if (row.id === untouched.id) row.title = "Tampered index title";
  }
  await fs.writeFile(path.join(directory, "index.json"), JSON.stringify(staleIndex), "utf8");
  const rebound = await store.list();
  assert.equal(rebound.find((m) => m.id === untouched.id)?.title, "Live edited title");

  // Explicit verifyIndex() forces full canonical payload binding even when index.json is untouched.
  await fs.writeFile(
    untouchedPath,
    JSON.stringify({ ...untouchedRaw, title: "Verified via verifyIndex", workspaceId: "ws-3" }),
    "utf8",
  );
  const verified = await store.verifyIndex();
  assert.equal(verified.find((m) => m.id === untouched.id)?.title, "Verified via verifyIndex");
  assert.equal((await store.getMeta(untouched.id))?.title, "Verified via verifyIndex");
});

test("deferStartupIndexVerification runs privacy cleanups at launch for unopened legacy, mismatched, and old-stamp-version chats", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-deferred-startup-privacy-");
  const writer = createChatStore(async () => directory);
  const cleanSibling = await writer.create({ title: "Clean sibling" });
  const legacyChat = await writer.create({ title: "Legacy privacy chat" });
  await writer.appendMessage(legacyChat.id, {
    role: "assistant",
    content: "Failed reply",
    pi: {
      role: "assistant",
      content: [],
      api: "openai-responses",
      provider: "openai",
      model: "gpt-5.4",
      usage: {
        input: 1,
        output: 1,
        cacheRead: 0,
        cacheWrite: 0,
        totalTokens: 2,
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
      },
      stopReason: "error",
      timestamp: 10,
    },
  });

  const canary1 = "PRIVATE_UNOPENED_LAUNCH_CANARY_1";
  const legacyPath = path.join(directory, `${legacyChat.id}.json`);
  const injectLegacyPi = async (canary: string) => {
    const raw = JSON.parse(await fs.readFile(legacyPath, "utf8")) as {
      messages: Array<Record<string, unknown>>;
    };
    const pi = raw.messages[0]?.pi as Record<string, unknown>;
    pi.errorMessage = `socket connection was closed ${canary}`;
    pi.diagnostics = { canary };
    delete raw.messages[0]?.providerFailure;
    await fs.writeFile(legacyPath, JSON.stringify(raw), "utf8");
  };

  // Case 1: Pre-PR legacy index.json (missing fileStamp) -> launch list() scrubs unopened chat.
  await injectLegacyPi(canary1);
  const indexPath = path.join(directory, "index.json");
  const unstamped = (
    JSON.parse(await fs.readFile(indexPath, "utf8")) as Array<Record<string, unknown>>
  ).map(({ fileStamp: _stamp, ...rest }) => rest);
  await fs.writeFile(indexPath, JSON.stringify(unstamped), "utf8");

  const firstLaunch = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
  });
  await firstLaunch.list(); // Never calls get(legacyChat.id)!
  const afterFirst = await fs.readFile(legacyPath, "utf8");
  assert.doesNotMatch(afterFirst, new RegExp(canary1, "u"));
  assert.equal(
    (JSON.parse(afterFirst) as { messages: Array<{ providerFailure?: { category?: string } }> })
      .messages[0]?.providerFailure?.category,
    "network",
  );

  // Subsequent clean launch reads 0 transcripts (both rows are now stamped v1).
  const cleanLaunchReads: string[] = [];
  const cleanLaunch = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
    readFile: async (target) => {
      cleanLaunchReads.push(path.basename(target));
      return fs.readFile(target, "utf8");
    },
  });
  await cleanLaunch.list();
  assert.deepEqual(cleanLaunchReads, ["index.json"]);

  // Case 2: Stamped index, external payload rewrite re-introduces legacy privacy fields ->
  // launch list() catches the stamp mismatch and scrubs ONLY that chat without reading cleanSibling.
  const canary2 = "PRIVATE_UNOPENED_LAUNCH_CANARY_2";
  await injectLegacyPi(canary2);
  const mismatchReads: string[] = [];
  const mismatchLaunch = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
    readFile: async (target) => {
      mismatchReads.push(path.basename(target));
      return fs.readFile(target, "utf8");
    },
  });
  await mismatchLaunch.list();
  assert.doesNotMatch(await fs.readFile(legacyPath, "utf8"), new RegExp(canary2, "u"));
  assert.equal(mismatchReads.includes(`${cleanSibling.id}.json`), false);

  // Case 3: Older stamp version (v0:...) forces reconciliation + privacy cleanup and upgrades to v1.
  const canary3 = "PRIVATE_UNOPENED_LAUNCH_CANARY_3";
  await injectLegacyPi(canary3);
  const stat3 = await fs.lstat(legacyPath, { bigint: true });
  const oldVersionIndex = (
    JSON.parse(await fs.readFile(indexPath, "utf8")) as Array<Record<string, unknown>>
  ).map((row) =>
    row.id === legacyChat.id
      ? { ...row, fileStamp: `v0:${stat3.ino}:${stat3.size}:${stat3.mtimeNs}` }
      : row,
  );
  await fs.writeFile(indexPath, JSON.stringify(oldVersionIndex), "utf8");

  const versionLaunch = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
  });
  await versionLaunch.list();
  assert.doesNotMatch(await fs.readFile(legacyPath, "utf8"), new RegExp(canary3, "u"));
  const upgradedIndex = JSON.parse(await fs.readFile(indexPath, "utf8")) as Array<{
    id: string;
    fileStamp?: string;
  }>;
  assert.match(
    upgradedIndex.find((row) => row.id === legacyChat.id)?.fileStamp ?? "",
    /^v1:\d+:\d+:-?\d+$/u,
  );
});

test("lazy unverified-index repair revalidates memoStamp so unrelated external index.json edits are never dropped", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-lazy-repair-memostamp-");
  const writer = createChatStore(async () => directory);
  const chatA = await writer.create({ title: "Chat A", workspaceId: "ws-1" });
  const chatB = await writer.create({ title: "Chat B", workspaceId: "ws-1" });
  const chatC = await writer.create({ title: "Chat C", workspaceId: "ws-1" });

  // Remove chatC from index.json initially so an external process can add it later.
  const indexPath = path.join(directory, "index.json");
  const fullIndex = JSON.parse(await fs.readFile(indexPath, "utf8")) as Array<
    Record<string, unknown>
  >;
  const chatCRow = fullIndex.find((row) => row.id === chatC.id)!;
  await fs.writeFile(
    indexPath,
    JSON.stringify(fullIndex.filter((row) => row.id !== chatC.id)),
    "utf8",
  );

  const store = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
  });
  // Cold list populates unverified memo with [chatA, chatB].
  assert.equal((await store.list()).length, 2);

  // 1. Drift repair: externally edit chatA.json AND externally add chatC to index.json.
  const chatAPath = path.join(directory, `${chatA.id}.json`);
  const chatARaw = JSON.parse(await fs.readFile(chatAPath, "utf8")) as Record<string, unknown>;
  await fs.writeFile(
    chatAPath,
    JSON.stringify({ ...chatARaw, title: "Chat A external edit" }),
    "utf8",
  );
  const currentDiskIndex = JSON.parse(await fs.readFile(indexPath, "utf8")) as Array<
    Record<string, unknown>
  >;
  await fs.writeFile(indexPath, JSON.stringify([...currentDiskIndex, chatCRow]), "utf8");

  const loadedA = await store.get(chatA.id);
  assert.equal(loadedA?.title, "Chat A external edit");

  const afterDriftIndex = JSON.parse(await fs.readFile(indexPath, "utf8")) as Array<{
    id: string;
    title: string;
  }>;
  assert.equal(afterDriftIndex.find((row) => row.id === chatA.id)?.title, "Chat A external edit");
  assert.ok(
    afterDriftIndex.some((row) => row.id === chatC.id),
    "external index.json addition of chatC must not be clobbered by chatA lazy repair",
  );

  // 2. Missing-payload repair: reset to fresh cold store with [chatA, chatB], then delete
  // chatA.json while externally adding chatC back to index.json.
  await fs.writeFile(
    indexPath,
    JSON.stringify(
      (JSON.parse(await fs.readFile(indexPath, "utf8")) as Array<Record<string, unknown>>).filter(
        (row) => row.id !== chatC.id,
      ),
    ),
    "utf8",
  );
  const store2 = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
  });
  assert.equal((await store2.list()).length, 2);

  await fs.rm(chatAPath);
  const diskBeforeMissing = JSON.parse(await fs.readFile(indexPath, "utf8")) as Array<
    Record<string, unknown>
  >;
  await fs.writeFile(indexPath, JSON.stringify([...diskBeforeMissing, chatCRow]), "utf8");

  assert.equal(await store2.get(chatA.id), null);
  const afterMissingIndex = JSON.parse(await fs.readFile(indexPath, "utf8")) as Array<{
    id: string;
  }>;
  assert.equal(
    afterMissingIndex.some((row) => row.id === chatA.id),
    false,
  );
  assert.ok(
    afterMissingIndex.some((row) => row.id === chatC.id),
    "external index.json addition of chatC must not be clobbered by missing-payload repair",
  );
  assert.deepEqual(new Set((await store2.list()).map((m) => m.id)), new Set([chatB.id, chatC.id]));

  // 3. Corrupt-payload quarantine repair: corrupt chatB.json while externally modifying index.json.
  const store3 = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
  });
  assert.equal((await store3.list()).length, 2);
  const chatD = await writer.create({ title: "Chat D", workspaceId: "ws-1" });
  const chatBPath = path.join(directory, `${chatB.id}.json`);
  await fs.writeFile(chatBPath, "{broken", "utf8");
  assert.equal(await store3.get(chatB.id), null);
  const afterCorruptIndex = JSON.parse(await fs.readFile(indexPath, "utf8")) as Array<{
    id: string;
  }>;
  assert.equal(
    afterCorruptIndex.some((row) => row.id === chatB.id),
    false,
  );
  assert.ok(
    afterCorruptIndex.some((row) => row.id === chatD.id),
    "external index.json addition of chatD must not be clobbered by corrupt-payload quarantine",
  );
});

test("readChat reconciles an unverified index even on chatCache hits populated by a pure read", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-lazy-repair-cache-hit-");
  const writer = createChatStore(async () => directory);
  const chat = await writer.create({ title: "Original cached title", workspaceId: "ws-1" });
  const pngBytes = Buffer.from(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
    "base64",
  );
  await writer.appendMessage(chat.id, {
    role: "user",
    content: "Check image",
    attachments: [
      {
        id: "img-1",
        name: "pixel.png",
        kind: "image",
        mimeType: "image/png",
        size: pngBytes.length,
        data: pngBytes.toString("base64"),
      },
    ],
  });
  const stored = await writer.getWithImageReferences(chat.id);
  const sha256 = stored?.messages[0]?.attachments?.[0]?.sha256;
  assert.ok(sha256);

  // Cold startup trusts stamped index.json (indexPayloadVerified === false).
  const store = createChatStore(async () => directory, undefined, {
    deferStartupIndexVerification: true,
  });
  assert.equal((await store.list())[0]?.title, "Original cached title");

  // Externally edit the chat payload while running (index.json stays untouched).
  const chatFile = path.join(directory, `${chat.id}.json`);
  const raw = JSON.parse(await fs.readFile(chatFile, "utf8")) as Record<string, unknown>;
  await fs.writeFile(
    chatFile,
    JSON.stringify({ ...raw, title: "Edited before pure cache", workspaceId: "ws-2" }),
    "utf8",
  );

  // Pure read via findStoredImage() populates chatCache with the edited payload without healing index.json.
  const imageMeta = await store.findStoredImage(chat.id, sha256);
  assert.equal(imageMeta?.mimeType, "image/png");
  const indexBeforeGet = JSON.parse(
    await fs.readFile(path.join(directory, "index.json"), "utf8"),
  ) as Array<{ id: string; title: string; workspaceId?: string }>;
  assert.equal(indexBeforeGet[0]?.title, "Original cached title");

  // Owner read via get() hits chatCache AND must still reconcile index.json!
  const loaded = await store.get(chat.id);
  assert.equal(loaded?.title, "Edited before pure cache");
  assert.equal((await store.getMeta(chat.id))?.title, "Edited before pure cache");
  assert.equal((await store.getMeta(chat.id))?.workspaceId, "ws-2");

  // Repeat for readWithImageReferencesReadOnly on a second pure-read cache hit.
  await fs.writeFile(
    chatFile,
    JSON.stringify({ ...raw, title: "Edited for readonly cache hit", workspaceId: "ws-3" }),
    "utf8",
  );
  assert.equal((await store.findStoredImage(chat.id, sha256))?.mimeType, "image/png");
  const projectedTitle = await store.readWithImageReferencesReadOnly(chat.id, (c) => c?.title);
  assert.equal(projectedTitle, "Edited for readonly cache hit");
  assert.equal((await store.getMeta(chat.id))?.title, "Edited for readonly cache hit");
  assert.equal((await store.getMeta(chat.id))?.workspaceId, "ws-3");
});

test("deferStartupIndexVerification handles 500 chats under simulated high-latency disk in O(1) file reads and reconciles only drifted files", async (t) => {
  const directory = await temporaryDirectory(t, "aiden-deferred-startup-scale-");
  const count = 500;
  const baseTime = 1_750_000_000_000;
  const metas = [];
  for (let i = 0; i < count; i += 1) {
    const id = `chat-${String(i).padStart(4, "0")}`;
    const createdAt = baseTime + i * 1000;
    const updatedAt = createdAt + 5000;
    const summaryRevision = `rev_${String(i).padStart(43, "a")}`;
    const chat = {
      id,
      title: `Scale chat ${i}`,
      workspaceId: `ws-${i % 5}`,
      providerId: "anthropic",
      model: "claude-sonnet-4-6",
      createdAt,
      updatedAt,
      summaryRevision,
      messages: [
        { id: `u-${i}`, role: "user", content: `Question ${i}`, createdAt },
        { id: `a-${i}`, role: "assistant", content: `Answer ${i}`, createdAt: updatedAt },
      ],
    };
    const filePath = path.join(directory, `${id}.json`);
    await fs.writeFile(filePath, JSON.stringify(chat), "utf8");
    const stat = await fs.lstat(filePath, { bigint: true });
    metas.push({
      id,
      title: chat.title,
      workspaceId: chat.workspaceId,
      providerId: chat.providerId,
      model: chat.model,
      preview: `Answer ${i}`,
      summaryRevision,
      fileStamp: `v1:${stat.ino}:${stat.size}:${stat.mtimeNs}`,
      lastAssistantMessageId: `a-${i}`,
      lastAssistantSequence: 1,
      lastAssistantAt: updatedAt,
      createdAt,
      updatedAt,
    });
  }
  metas.sort((a, b) => b.updatedAt - a.updatedAt);
  await fs.writeFile(path.join(directory, "index.json"), JSON.stringify(metas), "utf8");

  let filesRead = 0;
  let transcriptReads = 0;
  const cold = createChatStore(
    async () => directory,
    async (providerId) => providerId,
    {
      deferStartupIndexVerification: true,
      readFile: async (target) => {
        filesRead += 1;
        if (path.basename(target) !== "index.json") {
          transcriptReads += 1;
          await new Promise((resolve) => setTimeout(resolve, 25));
        }
        return fs.readFile(target, "utf8");
      },
    },
  );

  const listed = await cold.list();
  assert.equal(listed.length, count);
  assert.equal(listed[0]?.id, `chat-${String(count - 1).padStart(4, "0")}`);
  assert.equal("fileStamp" in listed[0]!, false);
  assert.equal(filesRead, 1);
  assert.equal(transcriptReads, 0);

  // Externally mutate 1 of the 500 chat files -> cold restart reads ONLY index.json + that 1 file.
  const driftedId = "chat-0250";
  const driftedPath = path.join(directory, `${driftedId}.json`);
  const driftedRaw = JSON.parse(await fs.readFile(driftedPath, "utf8")) as Record<string, unknown>;
  await fs.writeFile(
    driftedPath,
    JSON.stringify({ ...driftedRaw, title: "Single drifted scale chat" }),
    "utf8",
  );

  const driftFilesRead: string[] = [];
  const coldWithDrift = createChatStore(
    async () => directory,
    async (providerId) => providerId,
    {
      deferStartupIndexVerification: true,
      readFile: async (target) => {
        driftFilesRead.push(path.basename(target));
        return fs.readFile(target, "utf8");
      },
    },
  );
  const listedAfterDrift = await coldWithDrift.list();
  assert.equal(listedAfterDrift.length, count);
  assert.equal(
    listedAfterDrift.find((m) => m.id === driftedId)?.title,
    "Single drifted scale chat",
  );
  assert.deepEqual(driftFilesRead, ["index.json", `${driftedId}.json`]);
});
