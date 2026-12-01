import assert from "node:assert/strict";
import test from "node:test";
import {
  recoverStagedArtifactsAtStartup,
  type StagedArtifactRecoveryStore,
} from "./staged-artifact-startup-recovery.js";

interface FakeChat {
  id: string;
}

interface FakeRecovered {
  chatId: string;
  createdAt: number;
  model?: string;
  htmlArtifacts: string[];
  attachments: string[];
}

function fakeStore(
  pending: string[],
  staged: Record<string, Omit<FakeRecovered, "chatId">>,
): StagedArtifactRecoveryStore<FakeChat, FakeRecovered> & { seenChats: string[] } {
  const store = {
    seenChats: [] as string[],
    async pendingChatIds() {
      return pending;
    },
    async recover(chats: readonly FakeChat[], append: (recovered: FakeRecovered) => Promise<void>) {
      for (const chat of chats) {
        store.seenChats.push(chat.id);
        const record = staged[chat.id];
        if (record) await append({ chatId: chat.id, ...record });
      }
    },
  };
  return store;
}

test("appends one interrupted assistant message carrying only the chosen payload", async () => {
  const store = fakeStore(["a", "missing", "b"], {
    a: { createdAt: 10, model: "m1", htmlArtifacts: ["html-a"], attachments: ["img-a"] },
    b: { createdAt: 20, htmlArtifacts: ["html-b"], attachments: [] },
  });
  const appended: Array<{ chatId: string; message: Record<string, unknown> }> = [];
  const errors: unknown[] = [];

  await recoverStagedArtifactsAtStartup({
    available: true,
    store,
    payloadKey: "htmlArtifacts",
    loadChat: async (chatId) => (chatId === "missing" ? null : { id: chatId }),
    appendMessage: async (chatId, message) => {
      appended.push({ chatId, message });
    },
    onError: (error) => errors.push(error),
  });

  assert.deepEqual(errors, []);
  assert.deepEqual(
    store.seenChats,
    ["a", "b"],
    "a chat that no longer exists is not offered for recovery",
  );
  assert.deepEqual(appended, [
    {
      chatId: "a",
      message: {
        role: "assistant",
        content: "",
        htmlArtifacts: ["html-a"],
        createdAt: 10,
        model: "m1",
        providerFailure: {
          version: 1,
          category: "interrupted",
          attempts: 1,
          retryExhausted: false,
        },
      },
    },
    {
      chatId: "b",
      message: {
        role: "assistant",
        content: "",
        htmlArtifacts: ["html-b"],
        createdAt: 20,
        model: undefined,
        providerFailure: {
          version: 1,
          category: "interrupted",
          attempts: 1,
          retryExhausted: false,
        },
      },
    },
  ]);
  assert.ok(
    !("attachments" in appended[0].message),
    "the other payload is not copied into the message",
  );
});

test("an unavailable store is never read", async () => {
  let reads = 0;
  const store: StagedArtifactRecoveryStore<FakeChat, FakeRecovered> = {
    async pendingChatIds() {
      reads += 1;
      return ["a"];
    },
    async recover() {
      reads += 1;
    },
  };
  await recoverStagedArtifactsAtStartup({
    available: false,
    store,
    payloadKey: "attachments",
    loadChat: async () => {
      reads += 1;
      return null;
    },
    appendMessage: async () => undefined,
    onError: () => assert.fail("nothing ran, so nothing fails"),
  });
  assert.equal(reads, 0);
});

test("a failure is reported to onError instead of rejecting", async () => {
  const failure = new Error("append failed");
  const errors: unknown[] = [];
  await recoverStagedArtifactsAtStartup({
    available: true,
    store: fakeStore(["a"], { a: { createdAt: 1, htmlArtifacts: [], attachments: ["img"] } }),
    payloadKey: "attachments",
    loadChat: async (chatId) => ({ id: chatId }),
    appendMessage: async () => {
      throw failure;
    },
    onError: (error) => errors.push(error),
  });
  assert.deepEqual(errors, [failure]);
});
