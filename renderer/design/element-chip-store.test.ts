// The composer's element chips (design mode v2 Phase 4a, S123, S145): kept
// in memory per chat, deduplicated, capped, taken by id for a send and put
// back by undo.

import assert from "node:assert/strict";
import test from "node:test";

import type { DesignElementChip, DesignErrorChip, DesignTextEditChip } from "../shared/design-canvas/element-chips";
import { MAX_ATTACHMENTS_PER_MESSAGE as MAX_ATTACHMENTS, MAX_ATTACHMENT_INLINE_BYTES as MAX_INLINE_ATTACHMENT_BYTES } from "../shared/attachment-contract";
import type { Attachment } from "../lib/types";
import {
  addDesignElementChip,
  designElementChipTicket,
  clearDesignElementChips,
  designElementAttachments,
  designElementChipRoom,
  noteDesignElementChipsWorkspace,
  peekDesignElementChips,
  removeDesignElementChip,
  takeDesignElementChips,
} from "./element-chip-store";

let nextChat = 0;
const freshChat = () => `chat-${(nextChat += 1)}`;
const chip = (id: string, selector = `#${id}`): DesignElementChip => ({
  kind: "element",
  id,
  frameId: "app-1",
  frameTitle: "Pricing",
  frameKind: "app",
  route: "/pricing",
  viewport: { width: 1280, height: 800 },
  look: "light",
  owners: [],
  selector,
  tag: "section",
  text: id,
});
const PNG = "data:image/png;base64,iVBORw0KGgo=";
const ids = (chatId: string) => peekDesignElementChips(chatId)?.chips.map((entry) => entry.id) ?? [];

test("addDesignElementChip: added, then already for the same frame and selector, then full at 9", () => {
  const chatId = freshChat();
  assert.equal(addDesignElementChip(chatId, "ws", chip("a")), "added");
  assert.equal(addDesignElementChip(chatId, "ws", { ...chip("again"), selector: "#a" }), "already");
  for (let index = 1; index < 8; index += 1) assert.equal(addDesignElementChip(chatId, "ws", chip(`c${index}`)), "added");
  assert.equal(addDesignElementChip(chatId, "ws", chip("ninth")), "full");
  assert.equal(ids(chatId).length, 8);
  removeDesignElementChip(chatId, "a");
  assert.deepEqual(ids(chatId).slice(0, 1), ["c1"]);
  assert.equal(peekDesignElementChips(freshChat()), null, "another chat has none");
});

test("takeDesignElementChips then undo puts them back with chips added meanwhile kept", () => {
  const chatId = freshChat();
  addDesignElementChip(chatId, "ws", chip("a"), PNG);
  addDesignElementChip(chatId, "ws", chip("b"));
  const taken = takeDesignElementChips(chatId, ["a", "b"])!;
  assert.deepEqual(taken.chips.map((entry) => entry.id), ["a", "b"]);
  assert.equal(peekDesignElementChips(chatId), null);
  addDesignElementChip(chatId, "ws", chip("c"));
  taken.undo();
  assert.deepEqual(ids(chatId), ["c", "a", "b"]);
  assert.ok(peekDesignElementChips(chatId)!.crops.get("a"), "the crop came back with its chip");
});

test("takeDesignElementChips takes only the ids it is given; a chip added after the peek stays", () => {
  const chatId = freshChat();
  addDesignElementChip(chatId, "ws", chip("a"));
  const peeked = peekDesignElementChips(chatId)!.chips.map((entry) => entry.id);
  addDesignElementChip(chatId, "ws", chip("late"));
  const taken = takeDesignElementChips(chatId, peeked)!;
  assert.deepEqual(taken.chips.map((entry) => entry.id), ["a"]);
  assert.deepEqual(ids(chatId), ["late"]);
  taken.done();
  assert.deepEqual(ids(chatId), ["late"]);
});

test("noteDesignElementChipsWorkspace clears only when both ids are known and differ", () => {
  const chatId = freshChat();
  addDesignElementChip(chatId, "ws-1", chip("a"));
  noteDesignElementChipsWorkspace(chatId, undefined);
  noteDesignElementChipsWorkspace(chatId, "ws-1");
  assert.deepEqual(ids(chatId), ["a"]);
  noteDesignElementChipsWorkspace(chatId, "ws-2");
  assert.deepEqual(ids(chatId), []);
});

test("done drops the crops; clearDesignElementChips empties the chat", () => {
  const chatId = freshChat();
  addDesignElementChip(chatId, "ws", chip("a"), PNG);
  const taken = takeDesignElementChips(chatId, ["a"])!;
  taken.done();
  addDesignElementChip(chatId, "ws", chip("a"));
  assert.equal(peekDesignElementChips(chatId)!.crops.get("a"), undefined, "a chip added again has no old crop");
  clearDesignElementChips(chatId);
  assert.equal(peekDesignElementChips(chatId), null);
  assert.equal(takeDesignElementChips(chatId, ["a"]), null);
});

test("designElementAttachments fits after the comments' attachments and returns null when the text won't fit", () => {
  const chatId = freshChat();
  addDesignElementChip(chatId, "ws", chip("a"), PNG);
  addDesignElementChip(chatId, "ws", chip("b"), PNG);
  const { chips, crops } = peekDesignElementChips(chatId)!;
  const roomy = designElementAttachments({ chips, crops, existing: [], supportsImages: true, id: "send" })!;
  assert.deepEqual(roomy.map((attachment) => attachment.name), ["Design elements.txt", "Design element 1.png", "Design element 2.png"]);
  assert.match(roomy[0]!.text!, /"picture": "Design element 1\.png"/u);
  const noImages = designElementAttachments({ chips, crops, existing: [], supportsImages: false, id: "send" })!;
  assert.deepEqual(noImages.map((attachment) => attachment.name), ["Design elements.txt"]);
  const file = (index: number, size = 1): Attachment => ({ id: `f${index}`, name: `f${index}.txt`, kind: "text", mimeType: "text/plain", text: "x".repeat(size), size });
  // One slot left: the text goes, the pictures don't, and the block doesn't name them.
  const oneSlot = designElementAttachments({ chips, crops, existing: Array.from({ length: MAX_ATTACHMENTS - 1 }, (_, index) => file(index)), supportsImages: true, id: "send" })!;
  assert.deepEqual(oneSlot.map((attachment) => attachment.name), ["Design elements.txt"]);
  assert.doesNotMatch(oneSlot[0]!.text!, /picture/u);
  assert.equal(designElementAttachments({ chips, crops, existing: Array.from({ length: MAX_ATTACHMENTS }, (_, index) => file(index)), supportsImages: true, id: "send" }), null);
  assert.equal(designElementAttachments({ chips, crops, existing: [file(0, MAX_INLINE_ATTACHMENT_BYTES - 10)], supportsImages: true, id: "send" }), null);
});

test("a chat cleared while its send is in flight stays cleared when that send fails", () => {
  const chatId = freshChat();
  addDesignElementChip(chatId, "ws", chip("a"), PNG);
  const taken = takeDesignElementChips(chatId, ["a"])!;
  // The chat is deleted, or design mode confirmed off, while the message is going.
  clearDesignElementChips(chatId);
  taken.undo();
  assert.equal(peekDesignElementChips(chatId), null, "the cleared chip doesn't come back");
});

test("a failed send from one workspace never puts its chips into the chat's chips from another", () => {
  const chatId = freshChat();
  addDesignElementChip(chatId, "ws-1", chip("a"));
  const taken = takeDesignElementChips(chatId, ["a"])!;
  addDesignElementChip(chatId, "ws-2", chip("b"));
  taken.undo();
  assert.deepEqual(ids(chatId), ["b"]);

  const other = freshChat();
  addDesignElementChip(other, "ws-1", chip("c"));
  const going = takeDesignElementChips(other, ["c"])!;
  // The chat moved while it had no chips left to clear.
  noteDesignElementChipsWorkspace(other, "ws-2");
  going.undo();
  assert.equal(peekDesignElementChips(other), null);
});

test("a chip added in the chat's new workspace before the move is noted stops an older send from coming back", () => {
  const chatId = freshChat();
  addDesignElementChip(chatId, "ws-1", chip("a"));
  const going = takeDesignElementChips(chatId, ["a"])!;
  // The canvas opens on ws-2 before the chat's metadata says so.
  assert.equal(addDesignElementChip(chatId, "ws-2", chip("b")), "added");
  removeDesignElementChip(chatId, "b");
  going.undo();
  assert.equal(peekDesignElementChips(chatId), null, "the ws-1 chip doesn't come back into the ws-2 chat");

  // A send from the same workspace still comes back after an add.
  const same = freshChat();
  addDesignElementChip(same, "ws-1", chip("c"));
  const sending = takeDesignElementChips(same, ["c"])!;
  addDesignElementChip(same, "ws-1", chip("d"));
  sending.undo();
  assert.deepEqual(ids(same), ["d", "c"]);
});

test("an add started before a clear or a workspace move is stale: it adds nothing and leaves the new workspace's chips", () => {
  const chatId = freshChat();
  const ticket = designElementChipTicket(chatId);
  // Design mode is confirmed off while the picture is being taken.
  clearDesignElementChips(chatId);
  assert.equal(addDesignElementChip(chatId, "ws-1", chip("a"), undefined, ticket), "stale");
  assert.equal(peekDesignElementChips(chatId), null);

  const moved = freshChat();
  noteDesignElementChipsWorkspace(moved, "ws-1");
  const before = designElementChipTicket(moved);
  // The chat moves to ws-2, with no chips yet to clear, and gathers one there.
  noteDesignElementChipsWorkspace(moved, "ws-2");
  addDesignElementChip(moved, "ws-2", chip("b"), undefined, designElementChipTicket(moved));
  assert.equal(addDesignElementChip(moved, "ws-1", chip("a"), undefined, before), "stale");
  assert.deepEqual(ids(moved), ["b"], "the ws-2 chip stays");
});

// ---- Phase 4b: every kind in one store (S161, S180) ----

const JPG = "data:image/jpeg;base64,/9j/4AAQ";
const textEdit = (id: string, selector: string, after = "Team"): DesignTextEditChip => {
  const { kind: _kind, ...element } = chip(id, selector);
  return { ...element, kind: "text-edit", changes: [{ before: "Pro", after }] };
};
const pageError = (id: string, message = "Boom"): DesignErrorChip => ({
  kind: "error",
  id,
  origin: "page",
  appRoot: "web",
  frameId: "app-1",
  frameTitle: "Pricing",
  route: "/pricing",
  look: "light",
  message,
});

test("a text edit on the same element answers replaced and keeps one chip at the old position, with only the new crop kept", () => {
  const chatId = freshChat();
  addDesignElementChip(chatId, "ws", chip("a"));
  assert.equal(addDesignElementChip(chatId, "ws", textEdit("t1", "#hero"), PNG), "added");
  addDesignElementChip(chatId, "ws", chip("b"));
  assert.equal(designElementChipRoom(chatId, "ws", textEdit("t2", "#hero")), "replace");
  assert.equal(addDesignElementChip(chatId, "ws", textEdit("t2", "#hero", "Business"), JPG), "replaced");
  assert.deepEqual(ids(chatId), ["a", "t2", "b"]);
  const { chips, crops } = peekDesignElementChips(chatId)!;
  assert.deepEqual((chips[1] as DesignTextEditChip).changes, [{ before: "Pro", after: "Business" }]);
  assert.equal(crops.get("t1"), undefined, "the old crop is gone");
  assert.equal(crops.get("t2")?.mimeType, "image/jpeg");
});

test("with 8 chips queued, a text edit of a queued element still replaces; a new one is full", () => {
  const chatId = freshChat();
  addDesignElementChip(chatId, "ws", textEdit("t1", "#hero"));
  for (let index = 0; index < 7; index += 1) addDesignElementChip(chatId, "ws", chip(`c${index}`));
  assert.equal(designElementChipRoom(chatId, "ws", textEdit("t2", "#hero")), "replace");
  assert.equal(addDesignElementChip(chatId, "ws", textEdit("t2", "#hero")), "replaced");
  assert.equal(designElementChipRoom(chatId, "ws", textEdit("t3", "#new")), "full");
  assert.equal(addDesignElementChip(chatId, "ws", textEdit("t3", "#new")), "full");
  assert.equal(ids(chatId).length, 8);
});

test("an error duplicate answers already", () => {
  const chatId = freshChat();
  assert.equal(addDesignElementChip(chatId, "ws", pageError("x1")), "added");
  assert.equal(designElementChipRoom(chatId, "ws", pageError("x2")), "already");
  assert.equal(addDesignElementChip(chatId, "ws", pageError("x2")), "already");
  assert.equal(addDesignElementChip(chatId, "ws", pageError("x3", "Other")), "added");
  // An element chip on a frame with an error isn't its duplicate.
  assert.equal(addDesignElementChip(chatId, "ws", chip("e")), "added");
});

test("the cap of 8 counts every kind", () => {
  const chatId = freshChat();
  for (let index = 0; index < 3; index += 1) addDesignElementChip(chatId, "ws", chip(`c${index}`));
  for (let index = 0; index < 3; index += 1) addDesignElementChip(chatId, "ws", pageError(`x${index}`, `m${index}`));
  addDesignElementChip(chatId, "ws", textEdit("t0", "#t0"));
  addDesignElementChip(chatId, "ws", textEdit("t1", "#t1"));
  assert.equal(addDesignElementChip(chatId, "ws", pageError("x9", "late")), "full");
  assert.equal(addDesignElementChip(chatId, "ws", chip("late")), "full");
});

test("undo after a failed send puts back all kinds", () => {
  const chatId = freshChat();
  addDesignElementChip(chatId, "ws", chip("a"), PNG);
  addDesignElementChip(chatId, "ws", pageError("x"));
  addDesignElementChip(chatId, "ws", textEdit("t", "#t"), PNG);
  const taken = takeDesignElementChips(chatId, ["a", "x", "t"])!;
  assert.equal(peekDesignElementChips(chatId), null);
  taken.undo();
  assert.deepEqual(ids(chatId), ["a", "x", "t"]);
  assert.deepEqual(peekDesignElementChips(chatId)!.chips.map((entry) => entry.kind), ["element", "error", "text-edit"]);
  assert.ok(peekDesignElementChips(chatId)!.crops.get("t"));
});

test("a stale text edit replaces nothing", () => {
  const chatId = freshChat();
  addDesignElementChip(chatId, "ws", textEdit("t1", "#hero"));
  const ticket = designElementChipTicket(chatId);
  clearDesignElementChips(chatId);
  addDesignElementChip(chatId, "ws", textEdit("t1", "#hero"));
  assert.equal(addDesignElementChip(chatId, "ws", textEdit("t2", "#hero"), undefined, ticket), "stale");
  assert.deepEqual(ids(chatId), ["t1"]);
});
