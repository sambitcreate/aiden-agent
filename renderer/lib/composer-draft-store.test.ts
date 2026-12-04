import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, beforeEach, mock, test } from "node:test";
import {
  COMPOSER_DRAFT_WRITE_DELAY_MS,
  discardComposerDraft,
  flushComposerDraft,
  flushComposerDrafts,
  loadComposerDraft,
  loadComposerDraftGrabbedElements,
  loadComposerDraftGrabbedThumbnails,
  restoreUnsentMessage,
  saveComposerDraftGrabbedElements,
  saveComposerDraftText,
  stageComposerText,
  subscribeRestoredUnsentMessage,
  subscribeStagedComposerText,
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

function countStorageWrites(): { readonly count: number; restore: () => void } {
  const proto = Object.getPrototypeOf(localStorage) as Storage;
  const original = proto.setItem;
  const counter = { count: 0 };
  proto.setItem = function (this: Storage, name: string, value: string) {
    counter.count += 1;
    original.call(this, name, value);
  };
  return {
    get count() {
      return counter.count;
    },
    restore: () => {
      proto.setItem = original;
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
