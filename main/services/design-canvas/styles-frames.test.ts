// 5b (S235): placing a Styles frame, which every caller (Add ▸ Styles frame,
// canvas_place_frame and the frame after a draft) runs inside store.update.

import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { DesignAppsSnapshot } from "../../../renderer/shared/design-app.js";
import {
  DESIGN_CANVAS_LIMITS,
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../../../renderer/shared/design-canvas/schema.js";
import { DesignCanvasStore, DesignChatCanvases, type DesignCanvasUpdated } from "./store.js";
import { placeDraftedStylesFrame, placeStylesFrame } from "./styles-frames.js";
import { designTurnPages } from "./views.js";

const view = { x: 0, y: 0, w: 2000, h: 1600 };
let next = 0;
const newId = () => `s${++next}`;

function twoPages(...frames: DesignFrame[]): DesignCanvas {
  return {
    ...emptyDesignCanvas(),
    pages: [
      { id: "page-1", name: "One" },
      { id: "page-2", name: "Two" },
    ],
    frames,
  };
}

const place = (
  doc: DesignCanvas,
  appRoot: string,
  pageId = "page-1",
  createdBy: "person" | "aiden" = "person",
) =>
  placeStylesFrame(doc, { appRoot, title: `Styles of ${appRoot}`, pageId, createdBy, view, newId });

test("places a 960 × 720 frame on the page beside the view", () => {
  const note: DesignFrame = {
    id: "n",
    kind: "note",
    title: "n",
    text: "",
    x: 100,
    y: 100,
    w: 240,
    h: 160,
    pageId: "page-1",
    createdBy: "person",
  };
  const { doc, result } = place(twoPages(note), "apps/web", "page-1", "aiden");
  assert.ok("placed" in result);
  assert.equal(result.pageId, "page-1");
  const frame = doc.frames.find((entry) => entry.id === result.placed)!;
  assert.deepEqual(
    [frame.kind, frame.title, frame.appRoot, frame.w, frame.h, frame.createdBy, frame.pageId],
    ["styles", "Styles of apps/web", "apps/web", 960, 720, "aiden", "page-1"],
  );
  assert.deepEqual(
    [frame.x, frame.y],
    [note.x + note.w + 64, note.y],
    "right of the last frame in view, as every placement goes",
  );
});

test("a second for the same app root on that page is already", () => {
  const first = place(twoPages(), "apps/web");
  assert.ok("placed" in first.result);
  const second = place(first.doc, "apps/web");
  assert.deepEqual(second.result, { already: first.result.placed, pageId: "page-1" });
  assert.equal(second.doc, first.doc, "nothing changes");
});

test("another app root, or another page, places a new one", () => {
  const first = place(twoPages(), "apps/web");
  const admin = place(first.doc, "apps/admin");
  const elsewhere = place(admin.doc, "apps/web", "page-2");
  assert.ok("placed" in admin.result && "placed" in elsewhere.result);
  assert.equal(elsewhere.result.pageId, "page-2");
  assert.equal(elsewhere.doc.frames.filter((entry) => entry.kind === "styles").length, 3);
});

test("a full canvas answers full", () => {
  const full = twoPages(
    ...Array.from(
      { length: DESIGN_CANVAS_LIMITS.framesPerPage },
      (_, index): DesignFrame => ({
        id: `n${index}`,
        kind: "note",
        title: "n",
        text: "",
        x: index * 10,
        y: 0,
        w: 40,
        h: 40,
        pageId: "page-1",
        createdBy: "person",
      }),
    ),
  );
  const { doc, result } = place(full, "apps/web");
  assert.deepEqual(result, { error: "full" });
  assert.equal(doc, full);
});

test("an Aiden placement on a page with one for that app root is already and changes nothing", () => {
  const theirs = place(twoPages(), "apps/web", "page-1", "person");
  assert.ok("placed" in theirs.result);
  const aidens = place(theirs.doc, "apps/web", "page-1", "aiden");
  assert.deepEqual(aidens.result, { already: theirs.result.placed, pageId: "page-1" });
  assert.equal(aidens.doc, theirs.doc);
  const id = theirs.result.placed;
  assert.equal(
    aidens.doc.frames.find((frame) => frame.id === id)!.createdBy,
    "person",
    "the person's frame stays theirs",
  );
});

// 5b (S241): the frame Aiden places after a draft, through the real chat canvases.

/** Chat canvases under a temporary folder: `chat-1` is in `ws-1` until `moveTo` says otherwise. */
async function draftedCanvas(t: test.TestContext) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-styles-drafted-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  let workspaceOfChat: string | null = "ws-1";
  const store = new DesignChatCanvases({
    store: new DesignCanvasStore({ root: () => root }),
    workspaceIdOf: async () => workspaceOfChat,
  });
  const broadcasts: DesignCanvasUpdated[] = [];
  const focused: { pageId: string; frameIds: readonly string[] }[] = [];
  const snapshot = {
    workspaceId: "ws-1",
    target: "choose",
    apps: [],
    candidates: [{ appRoot: "apps/web", name: "Web shop", frameworkLabel: "Next.js" }],
    chosen: [],
  } as unknown as DesignAppsSnapshot;
  let nextId = 0;
  const input = (
    overrides: Partial<Parameters<typeof placeDraftedStylesFrame>[0]> = {},
  ): Parameters<typeof placeDraftedStylesFrame>[0] => ({
    chatId: "chat-1",
    workspaceId: "ws-1",
    appRoot: "apps/web",
    store,
    pages: designTurnPages({ chatId: "chat-1" }),
    apps: { snapshot: async () => snapshot },
    shouldSave: async () => true,
    broadcast: (update) => void broadcasts.push(update),
    focus: (request) => void focused.push(request),
    newId: () => `drafted-${++nextId}`,
    ...overrides,
  });
  return {
    store,
    broadcasts,
    focused,
    input,
    moveTo: (workspaceId: string) => {
      workspaceOfChat = workspaceId;
    },
    read: async () => (await store.get("chat-1", { workspaceId: "ws-1" })).doc,
  };
}

test("after a draft, Aiden's Styles frame lands on the turn's page titled with the app's label, and the chat is focused on it", async (t) => {
  const canvas = await draftedCanvas(t);
  const outcome = await placeDraftedStylesFrame(canvas.input());
  assert.ok("placed" in outcome);
  const doc = await canvas.read();
  const frame = doc.frames.find((entry) => entry.id === outcome.placed)!;
  assert.deepEqual(
    [frame.kind, frame.appRoot, frame.title, frame.createdBy, frame.pageId, frame.w, frame.h],
    ["styles", "apps/web", "Web shop", "aiden", doc.pages[0]!.id, 960, 720],
  );
  assert.equal(canvas.broadcasts.length >= 1, true, "open canvases are told");
  assert.equal(canvas.broadcasts[canvas.broadcasts.length - 1]!.revision, doc.revision);
  assert.deepEqual(canvas.focused, [{ pageId: doc.pages[0]!.id, frameIds: [outcome.placed] }]);

  // A root the snapshot doesn't know is titled with the root itself.
  const other = await placeDraftedStylesFrame(canvas.input({ appRoot: "packages/site" }));
  assert.ok("placed" in other);
  assert.equal(
    (await canvas.read()).frames.find((entry) => entry.id === other.placed)!.title,
    "packages/site",
  );
});

test("after a draft, a page that already has one for the app is focused and nothing is saved", async (t) => {
  const canvas = await draftedCanvas(t);
  const first = await placeDraftedStylesFrame(canvas.input());
  assert.ok("placed" in first);
  const before = await canvas.read();
  const broadcasts = canvas.broadcasts.length;
  const again = await placeDraftedStylesFrame(canvas.input());
  assert.deepEqual(again, { already: first.placed, pageId: first.pageId });
  assert.equal((await canvas.read()).revision, before.revision, "no save");
  assert.equal(canvas.broadcasts.length, broadcasts, "no broadcast");
  assert.deepEqual(canvas.focused[canvas.focused.length - 1], {
    pageId: first.pageId,
    frameIds: [first.placed],
  });
});

test("after a draft, leaving design mode while it waits places nothing, and nothing is focused", async (t) => {
  const canvas = await draftedCanvas(t);
  // Design mode is on when the placement starts and off by the time it reaches the canvas's chain.
  let checks = 0;
  const outcome = await placeDraftedStylesFrame(
    canvas.input({
      shouldSave: async () => {
        checks += 1;
        return checks === 1;
      },
    }),
  );
  assert.deepEqual(outcome, { skipped: "unavailable" });
  assert.equal(checks, 2, "checked when it started and again right before the write");
  assert.equal((await canvas.read()).frames.length, 0);
  assert.deepEqual([canvas.broadcasts, canvas.focused], [[], []]);
});

test("after a draft, a chat that moved to another workspace since its turn places nothing there", async (t) => {
  const canvas = await draftedCanvas(t);
  canvas.moveTo("ws-2");
  assert.deepEqual(await placeDraftedStylesFrame(canvas.input()), { skipped: "unavailable" });
  canvas.moveTo("ws-1");
  assert.equal((await canvas.read()).frames.length, 0);
  assert.deepEqual([canvas.broadcasts, canvas.focused], [[], []]);
});

test("after a draft, the placement waits for a design-mode entry still claiming the chat's page", async (t) => {
  const canvas = await draftedCanvas(t);
  let release!: () => void;
  const entry = new Promise<void>((resolve) => {
    release = resolve;
  });
  const placing = placeDraftedStylesFrame(canvas.input({ pendingEntry: () => entry }));
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal((await canvas.read()).frames.length, 0, "nothing lands before the entry settles");
  release();
  assert.ok("placed" in (await placing));
  assert.equal((await canvas.read()).frames.length, 1);
});

test("after a draft, a full page answers full and saves nothing", async (t) => {
  const canvas = await draftedCanvas(t);
  await canvas.store.update(
    "chat-1",
    (doc) => ({
      ...doc,
      frames: Array.from(
        { length: DESIGN_CANVAS_LIMITS.framesPerPage },
        (_, index): DesignFrame => ({
          id: `n${index}`,
          kind: "note",
          title: "n",
          text: "",
          x: index * 10,
          y: 0,
          w: 40,
          h: 40,
          pageId: doc.pages[0]!.id,
          createdBy: "person",
        }),
      ),
    }),
    { workspaceId: "ws-1" },
  );
  const revision = (await canvas.read()).revision;
  assert.deepEqual(await placeDraftedStylesFrame(canvas.input()), { skipped: "full" });
  assert.equal((await canvas.read()).revision, revision);
  assert.deepEqual(canvas.focused, []);
});
