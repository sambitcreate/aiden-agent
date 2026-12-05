import assert from "node:assert/strict";
import test from "node:test";
import { QueryClient } from "@tanstack/react-query";
import { isChatCacheDeleted, removeDeletedChatFromCache } from "./chat-deletion-cache.js";
import { queryKeys } from "./queries.js";
import { chatMessageQueue } from "./chat-message-queue.js";
import { loadComposerDraft, saveComposerDraftText } from "./composer-draft-store.js";
import { addDesignElementChip, peekDesignElementChips } from "../design/element-chip-store.js";
import {
  consistencyResultsFor,
  consistencyTicket,
  runConsistencyCheck,
} from "../design/consistency-check.js";
import { emptyDesignCanvas } from "../shared/design-canvas/schema.js";

test("successful deletion removes the exact transcript and tombstones late terminal delivery", async () => {
  const values = new Map<string, string>();
  const priorStorage = globalThis.localStorage;
  globalThis.localStorage = {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => {
      values.set(key, value);
    },
    removeItem: (key: string) => {
      values.delete(key);
    },
  } as Storage;
  try {
    const queryClient = new QueryClient();
    const deletedKey = queryKeys.chat("deleted-chat");
    const retainedKey = queryKeys.chat("retained-chat");
    queryClient.setQueryData(deletedKey, { id: "deleted-chat", messages: ["stale"] });
    queryClient.setQueryData(retainedKey, { id: "retained-chat", messages: ["keep"] });
    const queue = chatMessageQueue("deleted-chat");
    queue.add({ id: "queued", text: "unsent", attachments: [] });
    saveComposerDraftText("deleted-chat", "unsent draft");
    addDesignElementChip("deleted-chat", "ws", {
      kind: "element",
      id: "e1",
      frameId: "app-1",
      frameTitle: "Pricing",
      frameKind: "app",
      look: "light",
      owners: [],
      selector: "#a",
      tag: "div",
      text: "",
    });
    await runConsistencyCheck({
      ticket: consistencyTicket("deleted-chat", "ws", "page-1"),
      doc: {
        ...emptyDesignCanvas(),
        frames: [
          {
            id: "app-1",
            kind: "app",
            title: "Pricing",
            pageId: "page-1",
            x: 0,
            y: 0,
            w: 10,
            h: 10,
            createdBy: "person",
            appRoot: "web",
            route: "/",
          },
        ],
      },
      frameIds: "page",
      skippedReason: () => "not-live",
      api: {
        designSystem: async () => ({ status: "missing", appRoot: "web" }),
        driftChecked: async () => undefined,
      },
    });
    assert.notEqual(consistencyResultsFor("deleted-chat", "page-1"), null);

    await removeDeletedChatFromCache(queryClient, "deleted-chat");
    assert.deepEqual(queue.getSnapshot().messages, []);
    assert.equal(queue.getSnapshot().paused, true);
    assert.equal(loadComposerDraft("deleted-chat").text, "");
    assert.equal(
      peekDesignElementChips("deleted-chat"),
      null,
      "the chat's pointed-at elements go with it",
    );
    assert.equal(
      consistencyResultsFor("deleted-chat", "page-1"),
      null,
      "and its consistency results (5a, N2)",
    );

    assert.equal(queryClient.getQueryData(deletedKey), undefined);
    assert.deepEqual(queryClient.getQueryData(retainedKey), {
      id: "retained-chat",
      messages: ["keep"],
    });
    assert.equal(isChatCacheDeleted("deleted-chat"), true);
    assert.equal(isChatCacheDeleted("retained-chat"), false);

    const queuedTerminal = { id: "deleted-chat", messages: ["late assistant"] };
    if (!isChatCacheDeleted(queuedTerminal.id)) {
      queryClient.setQueryData(queryKeys.chat(queuedTerminal.id), queuedTerminal);
    }
    assert.equal(queryClient.getQueryData(deletedKey), undefined);
    queryClient.clear();
  } finally {
    globalThis.localStorage = priorStorage;
  }
});

test("deletion cancellation prevents an older in-flight read from reinstalling the chat", async () => {
  const queryClient = new QueryClient();
  let resolveRead: ((value: { id: string }) => void) | undefined;
  const read = queryClient.fetchQuery({
    queryKey: queryKeys.chat("in-flight-chat"),
    queryFn: () =>
      new Promise<{ id: string }>((resolve) => {
        resolveRead = resolve;
      }),
  });

  await Promise.resolve();
  await removeDeletedChatFromCache(queryClient, "in-flight-chat");
  resolveRead?.({ id: "in-flight-chat" });
  await assert.rejects(read);
  assert.equal(queryClient.getQueryData(queryKeys.chat("in-flight-chat")), undefined);
  queryClient.clear();
});
