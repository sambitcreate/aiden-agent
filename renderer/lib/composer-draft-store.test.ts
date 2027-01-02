import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, beforeEach, mock, test } from "node:test";
import {
  bumpComposerDraftRevision,
  COMPOSER_DRAFT_WRITE_DELAY_MS,
  COMPOSER_DRAFT_WRITE_MAX_WAIT_MS,
  discardComposerDraft,
  flushComposerDraft,
  flushComposerDrafts,
  getComposerDraftRevision,
  loadComposerDraft,
  loadComposerDraftGrabbedElements,
  loadComposerDraftGrabbedThumbnails,
  markComposerSubmission,
  restoreUnsentMessage,
  saveComposerDraftGrabbedElements,
  saveComposerDraftText,
  seedComposerAttachments,
  settleComposerSubmission,
  stageComposerText,
  subscribeRestoredUnsentMessage,
  subscribeStagedComposerText,
  takeComposerInputSourceSeed,
  takeComposerSkillSeed,
} from "./composer-draft-store";
import {
  GRABBED_ELEMENT_SCHEMA_VERSION,
  grabbedElementThumbnailId,
  type GrabbedElementContextV1,
} from "../shared/browser-element-grab";
import type { Attachment } from "./types";

beforeEach(() => {
  flushComposerDrafts();
  localStorage.clear();
});

function storedText(chatId: string): string | undefined {
  const raw = localStorage.getItem(`aiden:composer-draft:${chatId}`);
  return raw === null ? undefined : (JSON.parse(raw) as { text: string }).text;
}

let activeWriteCounter: { count: number } | null = null;
const storageProto = Object.getPrototypeOf(localStorage) as Storage;
const originalSetItem = storageProto.setItem;
// happy-dom's Storage proxy caches bound methods on first property access, so
// install one delegating wrapper before any test runs and swap the counter.
storageProto.setItem = function (this: Storage, name: string, value: string) {
  if (activeWriteCounter) activeWriteCounter.count += 1;
  originalSetItem.call(this, name, value);
};

function countStorageWrites(): { readonly count: number; restore: () => void } {
  const counter = { count: 0 };
  activeWriteCounter = counter;
  return {
    get count() {
      return counter.count;
    },
    restore: () => {
      if (activeWriteCounter === counter) activeWriteCounter = null;
    },
  };
}

afterEach(() => mock.timers.reset());

test("typing coalesces keystrokes into one storage write per delay, and the latest text wins", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  const writes = countStorageWrites();
  try {
    for (const text of ["H", "He", "Hel", "Hell", "Hello"])
      saveComposerDraftText("chat-typing", text);
    assert.equal(writes.count, 0, "no keystroke writes synchronously");
    assert.equal(loadComposerDraft("chat-typing").text, "Hello", "reads see the pending draft");

    mock.timers.tick(COMPOSER_DRAFT_WRITE_DELAY_MS);
    assert.equal(writes.count, 1);
    assert.equal(storedText("chat-typing"), "Hello");

    saveComposerDraftText("chat-typing", "Hello!");
    mock.timers.tick(COMPOSER_DRAFT_WRITE_DELAY_MS);
    assert.equal(writes.count, 2);
    assert.equal(storedText("chat-typing"), "Hello!");
  } finally {
    writes.restore();
  }
});

test("pagehide and beforeunload write pending drafts before the delay ends", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  saveComposerDraftText("chat-hide", "Unsent thought");
  window.dispatchEvent(new Event("pagehide"));
  assert.equal(storedText("chat-hide"), "Unsent thought");

  saveComposerDraftText("chat-unload", "Closing now");
  window.dispatchEvent(new Event("beforeunload"));
  assert.equal(storedText("chat-unload"), "Closing now");
});

test("leaving a chat writes its pending draft at once and leaves other chats pending", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  saveComposerDraftText("chat-left", "Draft A");
  saveComposerDraftText("chat-still-open", "Draft B");
  flushComposerDraft("chat-left");
  assert.equal(storedText("chat-left"), "Draft A");
  assert.equal(storedText("chat-still-open"), undefined);
  mock.timers.tick(COMPOSER_DRAFT_WRITE_DELAY_MS);
  assert.equal(storedText("chat-still-open"), "Draft B");
});

test("clearing the composer removes the stored draft once the write lands", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  saveComposerDraftText("chat-clear", "Something");
  flushComposerDrafts();
  saveComposerDraftText("chat-clear", "");
  mock.timers.tick(COMPOSER_DRAFT_WRITE_DELAY_MS);
  assert.equal(localStorage.getItem("aiden:composer-draft:chat-clear"), null);
});

test("discarding a chat drops its pending draft so a later timer cannot resurrect it", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  saveComposerDraftText("chat-discard", "Gone soon");
  discardComposerDraft("chat-discard");
  mock.timers.tick(COMPOSER_DRAFT_WRITE_DELAY_MS);
  assert.equal(localStorage.getItem("aiden:composer-draft:chat-discard"), null);
  assert.equal(loadComposerDraft("chat-discard").text, "");
});

test("staged text joins a closed chat's saved draft", () => {
  saveComposerDraftText("chat-a", "My own words");
  stageComposerText("chat-a", "Tell me more about B");
  assert.equal(loadComposerDraft("chat-a").text, "My own words\n\nTell me more about B");
});

test("a mounted composer receives staged text instead of storage", () => {
  const received: string[] = [];
  const unsubscribe = subscribeStagedComposerText("chat-b", (text) => received.push(text));
  stageComposerText("chat-b", "Drill into EMEA");
  stageComposerText("chat-other", "Elsewhere");
  unsubscribe();
  stageComposerText("chat-b", "After unmount");
  assert.deepEqual(received, ["Drill into EMEA"]);
  assert.equal(loadComposerDraft("chat-b").text, "After unmount");
  assert.equal(loadComposerDraft("chat-other").text, "Elsewhere");
});

test("staging the same request once adds it a single time, while plain staging appends again", () => {
  const request = "Please retry the helper.";
  stageComposerText("chat-once", request, { once: true });
  stageComposerText("chat-once", request, { once: true });
  assert.equal(loadComposerDraft("chat-once").text, request);

  stageComposerText("chat-twice", request);
  stageComposerText("chat-twice", request);
  assert.equal(loadComposerDraft("chat-twice").text, `${request}\n\n${request}`);
});

test("grabbed elements and thumbnails stay in memory per chat and never write to localStorage", () => {
  const element: GrabbedElementContextV1 = {
    version: GRABBED_ELEMENT_SCHEMA_VERSION,
    id: "el-1",
    label: "<Hero />",
    framework: "react",
    tagName: "section",
    selector: "section.hero",
    htmlSnippet: "<section></section>",
    boundingBox: { x: 0, y: 0, width: 100, height: 50 },
    pageUrl: "http://localhost:3000/",
    thumbnailAttachmentId: grabbedElementThumbnailId("el-1"),
    capturedAt: 1,
  };
  const thumb: Attachment = {
    id: grabbedElementThumbnailId("el-1"),
    name: "Hero.png",
    kind: "image",
    mimeType: "image/png",
    size: 4,
    data: "iVBORw0KGgo=",
  };

  saveComposerDraftGrabbedElements("chat-grab", [element], [thumb]);
  assert.equal(localStorage.length, 0, "grabbed elements never write to localStorage");
  assert.equal(loadComposerDraftGrabbedElements("chat-grab")[0]?.id, "el-1");
  assert.equal(loadComposerDraftGrabbedThumbnails("chat-grab")[0]?.id, thumb.id);

  discardComposerDraft("chat-grab");
  assert.deepEqual(loadComposerDraftGrabbedElements("chat-grab"), []);
  assert.deepEqual(loadComposerDraftGrabbedThumbnails("chat-grab"), []);

  const restored: Array<{ text: string; grabbedIds: string[] }> = [];
  const unsubscribe = subscribeRestoredUnsentMessage("chat-live", (payload) => {
    restored.push({
      text: payload.text,
      grabbedIds: (payload.grabbedElements ?? []).map((item) => item.id),
    });
  });
  restoreUnsentMessage("chat-live", "Retry this", [thumb], [element]);
  unsubscribe();
  assert.deepEqual(restored, [{ text: "Retry this", grabbedIds: ["el-1"] }]);

  restoreUnsentMessage("chat-closed", "Later", [thumb], [element]);
  assert.equal(loadComposerDraftGrabbedElements("chat-closed")[0]?.id, "el-1");
  discardComposerDraft("chat-closed");
});

test("sustained typing delays trailing debounce until pause or max-wait cap", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  const writes = countStorageWrites();
  try {
    saveComposerDraftText("chat-debounce", "a");
    mock.timers.tick(200);
    assert.equal(writes.count, 0, "does not write before trailing delay");

    saveComposerDraftText("chat-debounce", "ab");
    mock.timers.tick(200);
    assert.equal(writes.count, 0, "typing at 200ms pushes trailing delay past 400ms");

    mock.timers.tick(COMPOSER_DRAFT_WRITE_DELAY_MS);
    assert.equal(writes.count, 1, "writes once after pause");
    assert.equal(storedText("chat-debounce"), "ab");
  } finally {
    writes.restore();
  }
});

test("sustained typing flushes at COMPOSER_DRAFT_WRITE_MAX_WAIT_MS and flush/discard cancel timers", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  const writes = countStorageWrites();
  try {
    let draft = "";
    const stepMs = 200;
    const stepsBeforeMaxWait = Math.floor(COMPOSER_DRAFT_WRITE_MAX_WAIT_MS / stepMs) - 1;
    for (let step = 0; step <= stepsBeforeMaxWait; step += 1) {
      draft += String(step);
      saveComposerDraftText("chat-max-wait", draft);
      if (step < stepsBeforeMaxWait) {
        mock.timers.tick(stepMs);
        assert.equal(writes.count, 0, `no write yet before max-wait at step ${step}`);
      }
    }
    mock.timers.tick(stepMs);
    assert.equal(writes.count, 1, "max-wait caps starvation under continuous typing");
    assert.equal(storedText("chat-max-wait"), draft);

    // Flushing or discarding cancels both trailing and max-wait timers for the chat.
    saveComposerDraftText("chat-max-wait", `${draft}!`);
    flushComposerDraft("chat-max-wait");
    assert.equal(writes.count, 2);
    mock.timers.tick(COMPOSER_DRAFT_WRITE_MAX_WAIT_MS);
    assert.equal(writes.count, 2, "no duplicate timer write after flush");

    saveComposerDraftText("chat-max-wait", `${draft}!!`);
    discardComposerDraft("chat-max-wait");
    mock.timers.tick(COMPOSER_DRAFT_WRITE_MAX_WAIT_MS);
    assert.equal(writes.count, 2, "no timer write after discard");
  } finally {
    writes.restore();
  }
});

test("per-chat draft revision increments on text, attachment, grabbed-element, and manual edits", () => {
  const chatA = "chat-rev-a";
  const chatB = "chat-rev-b";
  const initialA = getComposerDraftRevision(chatA);
  const initialB = getComposerDraftRevision(chatB);

  saveComposerDraftText(chatA, "hello");
  const afterText = getComposerDraftRevision(chatA);
  assert.ok(afterText > initialA);
  assert.equal(getComposerDraftRevision(chatB), initialB, "other chats stay isolated");

  seedComposerAttachments(chatA, [
    {
      id: "att-1",
      kind: "text",
      name: "note.txt",
      mimeType: "text/plain",
      size: 5,
      text: "hello",
    },
  ]);
  const afterAttachment = getComposerDraftRevision(chatA);
  assert.ok(afterAttachment > afterText);

  saveComposerDraftGrabbedElements(chatA, [
    {
      version: GRABBED_ELEMENT_SCHEMA_VERSION,
      id: "el-1",
      label: "Button",
      framework: "react",
      tagName: "button",
      selector: "button.save",
      htmlSnippet: "<button>Save</button>",
      boundingBox: { x: 0, y: 0, width: 80, height: 32 },
      pageUrl: "https://example.com",
      capturedAt: 1,
    },
  ]);
  const afterGrabbed = getComposerDraftRevision(chatA);
  assert.ok(afterGrabbed > afterAttachment);

  const afterManualBump = bumpComposerDraftRevision(chatA);
  assert.equal(afterManualBump, afterGrabbed + 1);
  assert.equal(getComposerDraftRevision(chatA), afterManualBump);
  assert.equal(getComposerDraftRevision(chatB), initialB);
});

test("restoreUnsentMessage flushes mounted drafts immediately and seeds skill and inputSource when unmounted", () => {
  const mountedChat = "chat-restore-flush";
  const unmountedChat = "chat-restore-seeds";
  const selectedSkill = {
    workspaceId: "ws-1",
    invocation: {
      version: 1 as const,
      invocationId: "skill-1",
      displayName: "Review",
      source: "workspace" as const,
    },
  };

  // Mounted composer listener writes via saveComposerDraftText (normally debounced 400ms);
  // restoreUnsentMessage flushes it synchronously to localStorage with zero debounce window.
  const unsubscribe = subscribeRestoredUnsentMessage(mountedChat, (restored) => {
    saveComposerDraftText(mountedChat, restored.text);
  });
  try {
    restoreUnsentMessage(mountedChat, "Taken back prompt", [], [], {
      selectedSkill,
      inputSource: "voice",
    });
    const raw = localStorage.getItem(`aiden:composer-draft:${mountedChat}`);
    assert.ok(raw, "restored draft is persisted synchronously without waiting for debounce");
    assert.equal(JSON.parse(raw).text, "Taken back prompt");
  } finally {
    unsubscribe();
    discardComposerDraft(mountedChat);
  }

  // Unmounted composer stores text synchronously and seeds skill + inputSource in memory.
  restoreUnsentMessage(unmountedChat, "Unmounted voice prompt", [], [], {
    selectedSkill,
    inputSource: "voice",
  });
  assert.equal(loadComposerDraft(unmountedChat).text, "Unmounted voice prompt");
  assert.deepEqual(takeComposerSkillSeed(unmountedChat), selectedSkill);
  assert.equal(takeComposerSkillSeed(unmountedChat), undefined);
  assert.equal(takeComposerInputSourceSeed(unmountedChat), "voice");
  assert.equal(takeComposerInputSourceSeed(unmountedChat), undefined);
  discardComposerDraft(unmountedChat);
});

test("review comment drafts stay in memory per chat, clear on discard, and restore on failed send", async () => {
  const { loadComposerDraftReviewComments, saveComposerDraftReviewComments } =
    await import("./composer-draft-store");
  const chatA = "chat-rc-a";
  const chatB = "chat-rc-b";
  const commentA = {
    id: "rc-a",
    source: "diff" as const,
    filePath: "renderer/components/review-panel.tsx",
    rangeLabel: "L10-L12",
    comment: "Check truncation",
    excerpt: "+const a = 1;",
    fenceLanguage: "diff",
  };
  const commentB = {
    id: "rc-b",
    source: "file" as const,
    filePath: "renderer/components/files-panel.tsx",
    rangeLabel: "L40",
    comment: "Simplify handler",
    excerpt: "const b = 2;",
    fenceLanguage: "tsx",
  };

  saveComposerDraftReviewComments(chatA, [commentA]);
  saveComposerDraftReviewComments(chatB, [commentB]);

  assert.deepEqual(loadComposerDraftReviewComments(chatA), [commentA]);
  assert.deepEqual(loadComposerDraftReviewComments(chatB), [commentB]);
  assert.equal(localStorage.getItem(`aiden:composer-draft:${chatA}`), null);
  assert.equal(localStorage.getItem(`aiden:composer-draft:${chatB}`), null);

  discardComposerDraft(chatA);
  assert.deepEqual(loadComposerDraftReviewComments(chatA), []);
  assert.deepEqual(loadComposerDraftReviewComments(chatB), [commentB]);

  restoreUnsentMessage(chatA, "Retry comment", [], [], { reviewComments: [commentA] });
  assert.deepEqual(loadComposerDraftReviewComments(chatA), [commentA]);
  discardComposerDraft(chatA);
  discardComposerDraft(chatB);
});

function installStorageFlushStub(impl: () => Promise<void> = () => Promise.resolve()): {
  readonly count: number;
  restore: () => void;
} {
  let count = 0;
  const previousApi = window.aidenAPI;
  window.aidenAPI = {
    ...previousApi,
    storage: {
      flush: () => {
        count += 1;
        return impl();
      },
    },
  } as Window["aidenAPI"];
  return {
    get count() {
      return count;
    },
    restore: () => {
      window.aidenAPI = previousApi;
    },
  };
}

test("committed draft writes request an Electron session storage flush", async () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  const flushes = installStorageFlushStub();
  try {
    // No pending drafts: flushing does not issue an unnecessary IPC call.
    flushComposerDrafts();
    flushComposerDraft("chat-empty");
    assert.equal(flushes.count, 0);

    // Debounced typing batches multiple keystrokes and chats into a single flush.
    saveComposerDraftText("chat-1", "Hello");
    saveComposerDraftText("chat-1", "Hello world");
    saveComposerDraftText("chat-2", "Second draft");
    assert.equal(flushes.count, 0, "no flush before debounced commit");
    mock.timers.tick(COMPOSER_DRAFT_WRITE_DELAY_MS);
    assert.equal(flushes.count, 1, "one storage flush per committed batch");

    // pagehide and beforeunload flush pending drafts and request storage flush.
    saveComposerDraftText("chat-hide", "Leaving page");
    window.dispatchEvent(new Event("pagehide"));
    assert.equal(flushes.count, 2);

    saveComposerDraftText("chat-unload", "Closing window");
    window.dispatchEvent(new Event("beforeunload"));
    assert.equal(flushes.count, 3);

    // Single-chat flush (e.g. blur or chat switch) requests storage flush.
    saveComposerDraftText("chat-switch", "Switching away");
    flushComposerDraft("chat-switch");
    assert.equal(flushes.count, 4);

    // Direct writes (stageComposerText, markComposerSubmission, settleComposerSubmission) flush.
    stageComposerText("chat-staged", "Follow-up");
    assert.equal(flushes.count, 5);

    markComposerSubmission("chat-submit", "Send me");
    assert.equal(flushes.count, 6);

    settleComposerSubmission("chat-submit", true, "Send me");
    assert.equal(flushes.count, 7);

    // Discarding a draft requests storage flush.
    discardComposerDraft("chat-1");
    assert.equal(flushes.count, 8);
  } finally {
    flushes.restore();
  }
});

test("rejected storage flush promises are swallowed without failing draft writes", async () => {
  const flushes = installStorageFlushStub(() => Promise.reject(new Error("window closing")));
  try {
    markComposerSubmission("chat-reject", "Still saved");
    assert.equal(flushes.count, 1);
    assert.equal(storedText("chat-reject"), "Still saved");
    // Allow microtasks to settle to ensure no unhandledRejection escapes.
    await Promise.resolve();
  } finally {
    flushes.restore();
  }
});
