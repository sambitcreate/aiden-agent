import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  appRouteKey,
  DESIGN_CANVAS_LIMITS,
  emptyDesignCanvas,
  frameShowingDesignPage,
  type DesignCanvas,
  type DesignFrame,
} from "../../../renderer/shared/design-canvas/schema.js";
import { createWrittenPageInspector } from "./inspect-note.js";
import {
  createWrittenRouteTurn,
  EARLIER_PAGES_LIMIT,
  isDesignHtmlPath,
  RECENT_WRITTEN_PAGES_LIMIT,
  RecentWrittenPages,
  pagesWrittenInChat,
  routeWrittenFile,
  placeWrittenAppRoutes,
  placeWrittenPagesOnCanvas,
  writtenAppRoute,
  writtenPagePath,
  writtenRouteData,
} from "./written-pages.js";
import type { DesignViewState } from "../../../renderer/shared/design-canvas/canvas-summary.js";
import type { DesignChatView } from "../../../renderer/shared/design-canvas/view.js";
import { DesignCanvasStore, DesignChatCanvases } from "./store.js";
import { DesignCanvasViews, designTurnPages } from "./views.js";
import { placeArtifactsOnCanvas } from "./artifact-frames.js";
import { createDesignEntry } from "./entry.js";
import { createDesignTitleFollow } from "./title-follow.js";
import { PendingEntries } from "./written-pages.js";

const ids = () => {
  let next = 0;
  return () => `frame-${++next}`;
};

function canvas(frames: DesignFrame[]): DesignCanvas {
  return { ...emptyDesignCanvas(), frames };
}

const onPage = (pageId: string): DesignChatView => ({ pageId, viewport: { x: 0, y: 0, zoom: 1 } });

/**
 * Canvases under `root`: chat-1 and chat-2 share workspace ws-1, any other
 * chat has a workspace of its own name, and "deleted-chat" is gone.
 */
function canvasesAt(root: string) {
  const workspaceStore = new DesignCanvasStore({ root: () => root });
  const workspaceOf = (chatId: string) =>
    chatId === "deleted-chat" ? null : chatId === "chat-1" || chatId === "chat-2" ? "ws-1" : chatId;
  const store = new DesignChatCanvases({
    store: workspaceStore,
    workspaceIdOf: async (chatId) => workspaceOf(chatId),
  });
  const views = new DesignCanvasViews();
  const pages = (chatId: string, message?: DesignViewState) =>
    designTurnPages({ views, chatId, ...(message ? { message } : {}) });
  /** What a placement for `chatId` reaches the canvas through. */
  const via = (chatId: string, message?: DesignViewState) => ({
    chatId,
    store,
    pages: pages(chatId, message),
  });
  return { workspaceStore, store, views, pages, via };
}

const produced = (relativePath: string, operation: "written" | "edited" = "written") => ({
  kind: "file_line_changes",
  version: 1,
  additions: 3,
  deletions: 0,
  producedFile: { relativePath, operation, bytes: 120 },
});

test("only a first-party write or edit of a visible HTML page under design/ counts as a written page for inspection", () => {
  assert.equal(isDesignHtmlPath("design/home.html"), true);
  assert.equal(isDesignHtmlPath("app/pricing/page.tsx"), false);
  assert.equal(writtenPagePath("write_file", produced("design/home.html")), "design/home.html");
  assert.equal(
    writtenPagePath("edit_file", produced("design/Pricing.HTM", "edited")),
    "design/Pricing.HTM",
  );
  assert.equal(
    writtenPagePath("write_file", produced("design/parsely.css")),
    undefined,
    "a stylesheet is not a page",
  );
  assert.equal(
    writtenPagePath("write_file", produced(".agent/preview.html")),
    undefined,
    "hidden folders stay off",
  );
  assert.equal(writtenPagePath("write_file", produced("node_modules/pkg/index.html")), undefined);
  assert.equal(
    writtenPagePath("write_file", produced("design/node_modules/pkg/index.html")),
    undefined,
  );
  assert.equal(
    writtenPagePath("write_file", produced("index.html")),
    undefined,
    "a page outside design/ is not a design page",
  );
  assert.equal(
    writtenPagePath("write_file", produced("site/design/home.html")),
    undefined,
    "design/ means the workspace's own design folder",
  );
  assert.equal(
    writtenPagePath("write_file", produced("design/flows/checkout.html")),
    "design/flows/checkout.html",
  );
  assert.equal(
    writtenPagePath("run_command", produced("design/home.html")),
    undefined,
    "only file tools report what they wrote",
  );
  assert.equal(
    writtenPagePath("edit_file", produced("design/home.html", "written")),
    undefined,
    "the operation must match the tool",
  );
  assert.equal(writtenPagePath("write_file", { kind: "file_line_changes" }), undefined);
});

test("routes a running reply wrote join the saved ones for design mode's entry, newest last and bounded", () => {
  const recent = new RecentWrittenPages();
  recent.note("chat-1", "app/a/page.tsx");
  recent.note("chat-1", "app/b/page.tsx");
  recent.note("chat-1", "app/a/page.tsx");
  recent.note("chat-2", "app/other/page.tsx");
  assert.deepEqual(
    recent.merged("chat-1", ["app/old/page.tsx", "app/b/page.tsx"]),
    ["app/old/page.tsx", "app/b/page.tsx", "app/a/page.tsx"],
    "a file saved and written again counts once, at its newest place",
  );
  for (let index = 0; index < RECENT_WRITTEN_PAGES_LIMIT + 5; index += 1) {
    recent.note("chat-1", `app/p${index}/page.tsx`);
  }
  const merged = recent.merged("chat-1", ["app/old/page.tsx"]);
  assert.equal(
    merged.length,
    RECENT_WRITTEN_PAGES_LIMIT + 1,
    "merged keeps saved + bounded recent files",
  );
  assert.equal(merged[0], "app/old/page.tsx");
  assert.equal(merged[merged.length - 1], `app/p${RECENT_WRITTEN_PAGES_LIMIT + 4}/page.tsx`);
  recent.forget("chat-1");
  assert.deepEqual(recent.merged("chat-1", ["app/old/page.tsx"]), ["app/old/page.tsx"]);
  assert.deepEqual(recent.merged("chat-2", []), ["app/other/page.tsx"]);
});

/** A temporary workspace and canvas store. */
async function workspaceWith(t: test.TestContext, names: string[] = []) {
  const base = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-written-chat-page-"));
  t.after(() => fs.rm(base, { recursive: true, force: true }));
  const workspaceRoot = path.join(base, "workspace");
  await fs.mkdir(path.join(workspaceRoot, "design"), { recursive: true });
  for (const name of names)
    await fs.writeFile(
      path.join(workspaceRoot, "design", name),
      `<!doctype html><title>${name}</title>`,
    );
  return {
    workspaceRoot,
    canvases: canvasesAt(path.join(base, "canvases")),
    canvasesDir: path.join(base, "canvases"),
  };
}

const fileFrame = (id: string, relativePath: string, pageId: string): DesignFrame => ({
  id,
  kind: "file",
  title: relativePath,
  path: relativePath,
  x: 0,
  y: 0,
  w: 640,
  h: 436,
  designWidth: 1280,
  pageId,
  createdBy: "aiden",
});

/** Design-mode entry for `chatId`: other chats' views from `views`, and every chat live unless `gone` names it. */
function entryFor(
  canvases: ReturnType<typeof canvasesAt>,
  chatId: string,
  pageName: string,
  gone: readonly string[] = [],
) {
  return {
    pageName,
    otherViews: (workspaceId: string) => canvases.views.pageIdsOf(workspaceId, chatId),
    isLive: async (chatIds: string[]) => new Set(chatIds.filter((id) => !gone.includes(id))),
  };
}

test("shouldSave prevents recreating a deleted chat's canvas, and entry saves once with routes in order", async (t) => {
  const { canvases, canvasesDir } = await workspaceWith(t);
  const { workspaceStore: store, via } = canvases;
  const routes = Array.from({ length: EARLIER_PAGES_LIMIT }, (_, index) => ({
    appRoot: ".",
    route: `/page-${String(index).padStart(2, "0")}`,
  }));
  const broadcasts: string[] = [];
  const entry = entryFor(canvases, "chat-1", "Landing");

  // A deleted chat places nothing and writes no canvas.
  let canSave = false;
  const gone = await placeWrittenPagesOnCanvas({
    ...via("deleted-chat"),
    routes,
    shouldSave: () => true,
    broadcast: (update) => broadcasts.push(`${update.chatId}:${update.revision}`),
    newId: ids(),
    entry,
  });
  assert.deepEqual(gone.frameIds, [] as string[]);
  // Leaving design mode (or deleting the chat) before the save keeps the canvas unwritten.
  const aborted = await placeWrittenPagesOnCanvas({
    ...via("chat-1"),
    routes,
    shouldSave: () => canSave,
    broadcast: (update) => broadcasts.push(`${update.chatId}:${update.revision}`),
    newId: ids(),
    entry,
  });
  assert.deepEqual(aborted.frameIds, [] as string[]);
  assert.deepEqual(broadcasts, [] as string[]);
  await assert.rejects(fs.stat(path.join(canvasesDir, "ws-1.json")), { code: "ENOENT" });

  // Now allow saving and verify all 12 routes land oldest-to-newest in one write.
  canSave = true;
  const placed = await placeWrittenPagesOnCanvas({
    ...via("chat-1"),
    routes,
    shouldSave: () => canSave,
    broadcast: (update) => broadcasts.push(`${update.chatId}:${update.revision}`),
    newId: ids(),
    entry,
  });
  assert.equal(placed.frameIds.length, EARLIER_PAGES_LIMIT);
  const doc = await store.get("ws-1");
  assert.deepEqual(
    doc.frames.map((frame) => frame.route),
    routes.map((entryRoute) => entryRoute.route),
  );
  assert.deepEqual(broadcasts, ["chat-1:1"]);
});

test("leaving design mode while the route's save waits keeps the frame off the stored canvas", async (t) => {
  const { canvases } = await workspaceWith(t);
  const { workspaceStore, store, via } = canvases;
  let designMode = true;
  const broadcasts: number[] = [];
  const placed = await placeWrittenPagesOnCanvas({
    ...via("chat-1"),
    routes: [{ appRoot: ".", route: "/pricing" }],
    // The person leaves design mode once the save is already under way.
    store: {
      get: (chatId, options) => store.get(chatId, options),
      workspaceIdOf: (chatId) => store.workspaceIdOf(chatId),
      update: (chatId, mutate, options) =>
        store.update(
          chatId,
          (doc) => {
            designMode = false;
            return mutate(doc);
          },
          options,
        ),
    },
    shouldSave: () => designMode,
    broadcast: (update) => broadcasts.push(update.revision),
    newId: ids(),
  });
  assert.deepEqual(placed.frameIds, [] as string[]);
  assert.deepEqual(broadcasts, [] as number[]);
  assert.deepEqual((await workspaceStore.get("ws-1")).frames, []);
});

test("leaving design mode while the route's file is being written takes the frame back off, unless the mode is on again", async (t) => {
  const base = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-written-pages-exit-write-"));
  t.after(() => fs.rm(base, { recursive: true, force: true }));
  const run = async (chatId: string, backOnBeforeRetract: boolean) => {
    const { workspaceStore, store, via } = canvasesAt(path.join(base, "canvases"));
    let designMode = true;
    let calls = 0;
    const broadcasts: number[] = [];
    const placed = await placeWrittenPagesOnCanvas({
      ...via(chatId),
      routes: [{ appRoot: ".", route: "/pricing" }],
      store: {
        get: (id, options) => store.get(id, options),
        workspaceIdOf: (id) => store.workspaceIdOf(id),
        update: async (id, mutate, options) => {
          calls += 1;
          // The person enters design mode again before the take-back runs.
          if (calls === 2 && backOnBeforeRetract) designMode = true;
          const saved = await store.update(id, mutate, options);
          // The exit commits after the pre-write check passed, while the file was written.
          if (calls === 1) designMode = false;
          return saved;
        },
      },
      shouldSave: () => designMode,
      broadcast: (update) => broadcasts.push(update.revision),
      newId: ids(),
    });
    return {
      placedIds: placed.frameIds,
      broadcasts,
      frames: (await workspaceStore.get(chatId)).frames.map((frame) => frame.route),
    };
  };

  const exited = await run("chat-exit", false);
  assert.deepEqual(exited.placedIds, [] as string[]);
  assert.deepEqual(exited.frames, [] as string[]);
  assert.deepEqual(exited.broadcasts, [2], "open canvases hear about the take-back");

  const reentered = await run("chat-reenter", true);
  assert.deepEqual(
    reentered.frames,
    ["/pricing"],
    "a canvas the person opened again keeps the route",
  );
});

test("a written route auto-placed in a turn claims for a chat with none", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    pages: [...doc.pages, { id: "p2", name: "Pricing" }],
  }));
  await canvases.views.report("chat-1", "ws-1", onPage("p2"), 0);
  await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-1"),
    routes: [{ appRoot: ".", route: "/pricing" }],
    broadcast: () => undefined,
    newId: ids(),
  });
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.equal(doc.revision, 2, "the claim rides on the placement's write");
  assert.deepEqual(doc.chatPages, { "chat-1": "p2" });
});

test("a turn's message page beats the chat's kept page for a route written mid-turn", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    pages: [...doc.pages, { id: "p2", name: "Pricing" }],
  }));
  await canvases.views.report("chat-1", "ws-1", onPage("p2"), 0);
  const placed = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-1", { selection: [], pageId: "page-1" }),
    routes: [{ appRoot: ".", route: "/pricing" }],
    broadcast: () => undefined,
    newId: ids(),
  });
  assert.equal(placed.pageId, "page-1");
  assert.equal((await canvases.workspaceStore.get("ws-1")).frames[0]?.pageId, "page-1");
});

test("the first chat on a fresh canvas claims Page 1 without renaming it, adds no page, and shows it", async (t) => {
  const { canvases } = await workspaceWith(t);
  const placed = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-1"),
    routes: [],
    broadcast: () => undefined,
    newId: ids(),
    entry: entryFor(canvases, "chat-1", "Northwind landing"),
  });
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(doc.pages, [{ id: "page-1", name: "Page 1" }]);
  assert.deepEqual(doc.chatPages, { "chat-1": "page-1" });
  assert.deepEqual(placed.frameIds, []);
  assert.equal(placed.pageId, "page-1");
  assert.equal(placed.focusId, 1, "the claimed page is shown");
  assert.equal((await canvases.views.get("chat-1", "ws-1"))?.pageId, "page-1");
});

test("chat B entering a workspace whose first page is chat A's gets a page named after B, claimed and shown", async (t) => {
  const { canvases } = await workspaceWith(t);
  // Page 1 is A's, and empty: an empty page another chat claims is not shared.
  await canvases.store.update("chat-1", (doc) => ({ ...doc, chatPages: { "chat-1": "page-1" } }));
  const placed = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-2"),
    routes: [],
    broadcast: () => undefined,
    newId: ids(),
    entry: entryFor(canvases, "chat-2", "Pricing table"),
  });
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(
    doc.pages.map((page) => page.name),
    ["Page 1", "Pricing table"],
  );
  const page = doc.pages[1]!;
  assert.equal(page.namedFor, "chat-2");
  assert.deepEqual(doc.chatPages, { "chat-1": "page-1", "chat-2": page.id });
  assert.equal(placed.pageId, page.id);
  assert.equal(placed.focusId, 1);
  assert.equal((await canvases.views.get("chat-2", "ws-1"))?.pageId, page.id);
});

test("chat B's earlier routes go on the page made for it when the first page is chat A's", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    chatPages: { "chat-1": "page-1" },
    frames: [fileFrame("a-home", "design/a-home.html", "page-1")],
  }));
  const placed = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-2"),
    routes: [
      { appRoot: ".", route: "/pricing" },
      { appRoot: ".", route: "/about" },
    ],
    broadcast: () => undefined,
    newId: ids(),
    entry: entryFor(canvases, "chat-2", "Brand refresh"),
  });
  const doc = await canvases.workspaceStore.get("ws-1");
  const page = doc.pages.find((entry) => entry.name === "Brand refresh");
  assert.ok(page, "a page named after chat B");
  assert.equal(placed.pageId, page.id);
  assert.deepEqual(
    doc.frames.filter((frame) => frame.pageId === page.id).map((frame) => frame.route),
    ["/pricing", "/about"],
  );
  assert.equal(
    doc.frames.find((frame) => frame.id === "a-home")?.pageId,
    "page-1",
    "chat A's page is left alone",
  );
});

test("a page with frames that another chat's kept view is on is not taken; B gets its own page", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    frames: [fileFrame("a-home", "design/a-home.html", "page-1")],
  }));
  await canvases.views.report("chat-1", "ws-1", onPage("page-1"), 0);
  const placed = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-2"),
    routes: [],
    broadcast: () => undefined,
    newId: ids(),
    entry: entryFor(canvases, "chat-2", "Brand refresh"),
  });
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(
    doc.pages.map((page) => page.name),
    ["Page 1", "Brand refresh"],
  );
  assert.deepEqual(doc.chatPages, { "chat-2": doc.pages[1]!.id });
  assert.equal(placed.pageId, doc.pages[1]!.id);
});

test("a page with frames that only this chat has looked at is claimed as it is", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    frames: [fileFrame("other", "design/other.html", "page-1")],
  }));
  await canvases.views.report("chat-1", "ws-1", onPage("page-1"), 0);
  const placed = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-1"),
    routes: [{ appRoot: ".", route: "/pricing" }],
    broadcast: () => undefined,
    newId: ids(),
    entry: entryFor(canvases, "chat-1", "Landing"),
  });
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(doc.pages, [{ id: "page-1", name: "Page 1" }]);
  assert.deepEqual(doc.chatPages, { "chat-1": "page-1" });
  assert.equal(placed.pageId, "page-1");
  assert.equal(doc.frames.find((frame) => frame.route === "/pricing")?.pageId, "page-1");
});

test("a claim of a chat that no longer exists does not stop the page being claimed", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    chatPages: { "chat-gone": "page-1" },
  }));
  const placed = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-2"),
    routes: [],
    broadcast: () => undefined,
    newId: ids(),
    entry: entryFor(canvases, "chat-2", "Pricing table", ["chat-gone"]),
  });
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.equal(doc.pages.length, 1);
  assert.equal(placed.pageId, "page-1");
  // The gone chat's entry is dropped in the same write.
  assert.deepEqual(doc.chatPages, { "chat-2": "page-1" });
});

test("a page named for another chat is never taken by takeAsItIs", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    pages: [{ id: "page-1", name: "Landing", namedFor: "chat-1" }],
  }));
  const placed = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-2"),
    routes: [],
    broadcast: () => undefined,
    newId: ids(),
    entry: entryFor(canvases, "chat-2", "Pricing table"),
  });
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(
    doc.pages.map((page) => [page.name, page.namedFor]),
    [
      ["Landing", "chat-1"],
      ["Pricing table", "chat-2"],
    ],
  );
  assert.equal(placed.pageId, doc.pages[1]!.id);
});

test("a page named for a chat that no longer exists is taken, and the mark goes in the same write", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    pages: [{ id: "page-1", name: "Landing", namedFor: "chat-gone" }],
  }));
  const placed = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-2"),
    routes: [],
    broadcast: () => undefined,
    newId: ids(),
    entry: entryFor(canvases, "chat-2", "Pricing table", ["chat-gone"]),
  });
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(doc.pages, [{ id: "page-1", name: "Landing" }]);
  assert.equal(placed.pageId, "page-1");
  assert.deepEqual(doc.chatPages, { "chat-2": "page-1" });
});

test("a chat entering again keeps its claim, adds no page and still shows it", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    pages: [...doc.pages, { id: "p2", name: "Flows" }],
    chatPages: { "chat-1": "p2" },
    frames: [liveFrame("pricing", "/pricing", { pageId: "p2" })],
  }));
  // The chat last looked at page 1; its claim is still p2.
  await canvases.views.report("chat-1", "ws-1", onPage("page-1"), 0);
  const before = await canvases.workspaceStore.get("ws-1");
  const broadcasts: unknown[] = [];
  const placed = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-1"),
    routes: [{ appRoot: ".", route: "/pricing" }],
    broadcast: (update) => broadcasts.push(update),
    newId: ids(),
    entry: entryFor(canvases, "chat-1", "Landing"),
  });
  assert.deepEqual(placed.frameIds, []);
  assert.deepEqual(await canvases.workspaceStore.get("ws-1"), before, "the canvas is untouched");
  assert.deepEqual(broadcasts, []);
  assert.equal(placed.pageId, "p2");
  assert.equal(placed.focusId, 1);
  assert.equal((await canvases.views.get("chat-1", "ws-1"))?.pageId, "p2");
});

test("two chats entering a fresh canvas at once end on Page 1 and a new page", async (t) => {
  const { canvases } = await workspaceWith(t);
  const enter = (chatId: string, title: string) =>
    placeWrittenPagesOnCanvas({
      ...canvases.via(chatId),
      routes: [],
      broadcast: () => undefined,
      newId: () => `page-${chatId}`,
      entry: entryFor(canvases, chatId, title),
    });
  const [a, b] = await Promise.all([enter("chat-1", "Landing"), enter("chat-2", "Pricing")]);
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.equal(doc.pages.length, 2);
  assert.notEqual(a.pageId, b.pageId);
  assert.deepEqual(
    new Set(Object.values(doc.chatPages)),
    new Set(doc.pages.map((page) => page.id)),
  );
  assert.deepEqual(doc.chatPages, { "chat-1": a.pageId, "chat-2": b.pageId });
  assert.equal(doc.pages[0]!.name, "Page 1");
  const made = doc.pages[1]!;
  assert.equal(
    doc.chatPages[made.namedFor!],
    made.id,
    "the new page is named for the chat that claimed it",
  );
});

test("B's new page is numbered when a page already has B's title", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    pages: [...doc.pages, { id: "p2", name: "Pricing" }],
    chatPages: { "chat-1": "page-1" },
  }));
  await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-2"),
    routes: [],
    broadcast: () => undefined,
    newId: () => "page-b",
    entry: entryFor(canvases, "chat-2", "pricing"),
  });
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(
    doc.pages.map((page) => page.name),
    ["Page 1", "pricing 2", "Pricing"],
  );
  assert.equal(doc.chatPages["chat-2"], "page-b");
});

test("at the page limit, a chat whose page is taken shares it", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    pages: Array.from({ length: DESIGN_CANVAS_LIMITS.pages }, (_, index) => ({
      id: `page-${index + 1}`,
      name: `Page ${index + 1}`,
    })),
    chatPages: { "chat-1": "page-1" },
  }));
  const placed = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-2"),
    routes: [],
    broadcast: () => undefined,
    newId: () => "page-b",
    entry: entryFor(canvases, "chat-2", "Pricing"),
  });
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.equal(doc.pages.length, DESIGN_CANVAS_LIMITS.pages);
  assert.deepEqual(doc.chatPages, { "chat-1": "page-1", "chat-2": "page-1" });
  assert.equal(placed.pageId, "page-1");
});

test("leaving design mode while entry's file is being written takes back the added page and the claim on it", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    chatPages: { "chat-1": "page-1" },
    frames: [fileFrame("a-home", "design/a-home.html", "page-1")],
  }));
  let designMode = true;
  let calls = 0;
  const via = canvases.via("chat-2");
  const placed = await placeWrittenPagesOnCanvas({
    ...via,
    store: {
      get: (id, options) => canvases.store.get(id, options),
      workspaceIdOf: (id) => canvases.store.workspaceIdOf(id),
      update: async (id, mutate, options) => {
        calls += 1;
        const saved = await canvases.store.update(id, mutate, options);
        if (calls === 1) designMode = false;
        return saved;
      },
    },
    shouldSave: () => designMode,
    routes: [{ appRoot: ".", route: "/pricing" }],
    broadcast: () => undefined,
    newId: ids(),
    entry: entryFor(canvases, "chat-2", "Brand refresh"),
  });
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(
    doc.pages.map((page) => page.name),
    ["Page 1"],
    "no empty page is left on the shared canvas",
  );
  assert.deepEqual(
    doc.frames.map((frame) => frame.id),
    ["a-home"],
  );
  assert.deepEqual(doc.chatPages, { "chat-1": "page-1" });
  assert.equal(placed.focusId, undefined, "nothing is shown");
});

test("with design mode turned off before the write, no claim is made and nothing is shown", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({ ...doc, chatPages: { "chat-1": "page-1" } }));
  const before = await canvases.workspaceStore.get("ws-1");
  const placed = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-2"),
    shouldSave: () => false,
    routes: [{ appRoot: ".", route: "/pricing" }],
    broadcast: () => undefined,
    newId: ids(),
    entry: entryFor(canvases, "chat-2", "Brand refresh"),
  });
  assert.deepEqual(await canvases.workspaceStore.get("ws-1"), before);
  assert.deepEqual(placed.frameIds, []);
  assert.equal(placed.focusId, undefined);
  assert.equal(await canvases.views.get("chat-2", "ws-1"), undefined);
});

test("an entry still running when its chat moves to another workspace writes nothing back to the canvas it left", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({ ...doc, chatPages: { "chat-1": "page-1" } }));
  const before = await canvases.workspaceStore.get("ws-1");
  // chat-2 starts in ws-1; the move points it at ws-2 while entry waits.
  const workspaces = new Map([
    ["chat-1", "ws-1"],
    ["chat-2", "ws-1"],
  ]);
  const store = new DesignChatCanvases({
    store: canvases.workspaceStore,
    workspaceIdOf: async (chatId) => workspaces.get(chatId) ?? null,
  });
  let release: () => void = () => undefined;
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  let reached: () => void = () => undefined;
  const waiting = new Promise<void>((resolve) => {
    reached = resolve;
  });
  const entry = placeWrittenPagesOnCanvas({
    chatId: "chat-2",
    store,
    pages: canvases.pages("chat-2"),
    shouldSave: () => true,
    routes: [{ appRoot: ".", route: "/pricing" }],
    broadcast: () => undefined,
    newId: ids(),
    entry: {
      ...entryFor(canvases, "chat-2", "Brand refresh"),
      isLive: async (chatIds: string[]) => {
        reached();
        await held;
        return new Set(chatIds);
      },
    },
  });
  await waiting;
  // The move commits, then the old canvas's cleanup finds nothing of chat-2's.
  workspaces.set("chat-2", "ws-2");
  release();
  const placed = await entry;
  assert.deepEqual(
    await canvases.workspaceStore.get("ws-1"),
    before,
    "no claim, named page or frames come back to ws-1",
  );
  assert.deepEqual(placed.frameIds, []);
  assert.equal(placed.focusId, undefined);
});

test("a chat that moves while its turn's claim asks which chats are live claims nothing there, and gets no focus", async (t) => {
  const { canvases } = await workspaceWith(t);
  // chatPages is full, so the claim waits on liveness after the save.
  const others = Array.from(
    { length: DESIGN_CANVAS_LIMITS.chatPages },
    (_, index) => `old-${index}`,
  );
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    chatPages: Object.fromEntries(others.map((id) => [id, "page-1"])),
  }));
  const workspaces = new Map([["chat-2", "ws-1"]]);
  const store = new DesignChatCanvases({
    store: canvases.workspaceStore,
    workspaceIdOf: async (chatId) => workspaces.get(chatId) ?? null,
  });
  let asked = 0;
  const placed = await placeWrittenPagesOnCanvas({
    chatId: "chat-2",
    store,
    pages: canvases.pages("chat-2"),
    routes: [{ appRoot: ".", route: "/pricing" }],
    broadcast: () => undefined,
    newId: ids(),
    isLive: async () => {
      asked += 1;
      // The move commits while the claim waits; every old chat is gone, so there would be room.
      workspaces.set("chat-2", "ws-2");
      return new Set<string>();
    },
  });
  assert.equal(asked, 1, "the claim asked which chats are live");
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.equal(
    Object.prototype.hasOwnProperty.call(doc.chatPages, "chat-2"),
    false,
    "no claim in the workspace it left",
  );
  assert.deepEqual(
    [placed.frameIds, placed.pageId, placed.focusId],
    [[], undefined, undefined],
    "no focus for the old page",
  );
});

test("a turn's write while design mode's entry runs waits for it, lands on the chat's new page, and the page takes the newest title", async (t) => {
  const { workspaceRoot, canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({ ...doc, chatPages: { "chat-1": "page-1" } }));
  const pending = new PendingEntries();
  // The auto-title lands while entry runs.
  const titles = new Map([["chat-2", "Pricing table"]]);
  const focused: { chatId: string; pageId: string; focusId?: number }[] = [];
  const enter = createDesignEntry({
    store: canvases.store,
    views: canvases.views,
    recent: new RecentWrittenPages(),
    pending,
    titleFollow: createDesignTitleFollow({
      canvases: canvases.store,
      titleOf: async (chatId) => titles.get(chatId),
      broadcast: () => undefined,
    }),
    isLive: async (chatIds) => new Set(chatIds),
    designModeOn: async () => true,
    broadcast: () => undefined,
    focus: (request) => focused.push(request),
    newId: () => "page-chat-2",
  });
  const entered = enter({ id: "chat-2", title: "New chat", messages: [] }, workspaceRoot);
  // The turn places a visual right away.
  const placed = placeArtifactsOnCanvas({
    ...canvases.via("chat-2"),
    broadcast: () => undefined,
    newId: () => "frame-visual",
    artifacts: [{ mediaId: "m1", title: "Chart" }],
    pendingEntry: () => pending.wait("chat-2"),
  });
  await Promise.all([entered, placed]);
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(doc.chatPages, { "chat-1": "page-1", "chat-2": "page-chat-2" });
  assert.deepEqual(
    doc.pages.find((page) => page.id === "page-chat-2"),
    { id: "page-chat-2", name: "Pricing table", namedFor: "chat-2" },
  );
  assert.equal(doc.frames.find((frame) => frame.id === "frame-visual")?.pageId, "page-chat-2");
  assert.deepEqual(
    focused.map(({ chatId, pageId }) => [chatId, pageId]),
    [["chat-2", "page-chat-2"]],
  );
  assert.equal(typeof focused[0]?.focusId, "number");
});

// ── 3b (S83): route files Aiden writes land as live app frames ──

const nextApp = (appRoot = ".", framework: "next" | "vite" = "next") => ({
  appRoot,
  framework,
  frameworkLabel: framework,
});
const routeData = (
  candidates: ReturnType<typeof nextApp>[],
  params: Record<string, Record<string, string[]>> = {},
) =>
  writtenRouteData(
    { apps: [], candidates },
    {
      version: 1,
      apps: Object.entries(params).map(([root, values]) => ({ root, params: values })),
    },
  );
const appFramesOf = (doc: DesignCanvas) =>
  doc.frames
    .filter((frame) => frame.kind === "app")
    .map((frame) => ({ appRoot: frame.appRoot, route: frame.route, pageId: frame.pageId }));

/** A turn of route writes, one placement call each, as llm-client runs them; returns each call's `added`. */
async function writeRoutes(
  canvases: ReturnType<typeof canvasesAt>,
  files: string[],
  options: {
    data?: ReturnType<typeof routeData>;
    chatId?: string;
    newId?: () => string;
    loads?: { count: number };
  } = {},
) {
  const turn = createWrittenRouteTurn({
    load: async () => {
      if (options.loads) options.loads.count += 1;
      return options.data ?? routeData([nextApp()]);
    },
  });
  const added: number[][] = [];
  const newId = options.newId ?? ids();
  for (const file of files) {
    const route = await turn.routeFor(file);
    if (!route || turn.room() === 0) continue;
    const placed = await placeWrittenPagesOnCanvas({
      ...canvases.via(options.chatId ?? "chat-1"),
      routes: [route],
      broadcast: () => undefined,
      newId,
    });
    turn.placed(placed.added.length);
    added.push(placed.added);
  }
  return added;
}

test("3b: a written Next route file lands once as a live frame on the turn's page", async (t) => {
  const { canvases } = await workspaceWith(t);
  assert.deepEqual(await writeRoutes(canvases, ["app/pricing/page.tsx"]), [[1280]]);
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(appFramesOf(doc), [{ appRoot: ".", route: "/pricing", pageId: "page-1" }]);
  const frame = doc.frames.find((entry) => entry.kind === "app")!;
  assert.deepEqual(
    [frame.viewport, frame.scale, frame.createdBy],
    [{ width: 1280, height: 800 }, 0.5, "aiden"],
  );

  assert.deepEqual(
    await writeRoutes(canvases, ["app/pricing/page.tsx", "app/pricing/page.tsx"]),
    [[], []],
    "an edit, now or next turn, adds nothing",
  );
  assert.equal(appFramesOf(await canvases.workspaceStore.get("ws-1")).length, 1);
});

test("3b: a frame the person placed for the route counts, and non-route files place nothing", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    frames: [
      {
        id: "mine",
        kind: "app",
        title: "/pricing",
        appRoot: ".",
        route: "/pricing",
        viewport: { width: 390, height: 844 },
        scale: 0.5,
        x: 0,
        y: 0,
        w: 195,
        h: 458,
        pageId: "page-1",
        createdBy: "person",
      },
    ],
  }));
  assert.deepEqual(
    await writeRoutes(canvases, [
      "app/pricing/page.tsx",
      "app/pricing/PriceCard.tsx",
      "app/layout.tsx",
    ]),
    [[]],
  );
  assert.deepEqual(
    appFramesOf(await canvases.workspaceStore.get("ws-1")).map((frame) => frame.route),
    ["/pricing"],
  );
});

test("3b: a dynamic route lands only with canvas.json's first value for it", async (t) => {
  const { canvases } = await workspaceWith(t);
  assert.deepEqual(await writeRoutes(canvases, ["app/blog/[slug]/page.tsx"]), []);
  const data = routeData([nextApp()], { ".": { "/blog/[slug]": ["hello-world", "second"] } });
  assert.deepEqual(await writeRoutes(canvases, ["app/blog/[slug]/page.tsx"], { data }), [[1280]]);
  assert.deepEqual(
    appFramesOf(await canvases.workspaceStore.get("ws-1")).map((frame) => frame.route),
    ["/blog/hello-world"],
  );
});

test("3b: a route the person took off the canvas isn't put back", async (t) => {
  const { canvases } = await workspaceWith(t);
  await writeRoutes(canvases, ["app/pricing/page.tsx"]);
  const placed = await canvases.workspaceStore.get("ws-1");
  await canvases.workspaceStore.save("ws-1", { ...placed, frames: [] }, placed.revision);
  assert.deepEqual((await canvases.workspaceStore.get("ws-1")).removedAppRoutes, [
    appRouteKey(".", "/pricing"),
  ]);
  assert.deepEqual(await writeRoutes(canvases, ["app/pricing/page.tsx"]), [[]]);
  assert.deepEqual(appFramesOf(await canvases.workspaceStore.get("ws-1")), []);
});

test("3b: chat A's route lands on A's page while chat B looks at its own", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    pages: [...doc.pages, { id: "p2", name: "B" }],
  }));
  await canvases.views.report("chat-2", "ws-1", onPage("p2"), 0);
  await canvases.views.report("chat-1", "ws-1", onPage("page-1"), 0);
  await writeRoutes(canvases, ["app/about/page.tsx"], { chatId: "chat-1" });
  assert.deepEqual(
    appFramesOf(await canvases.workspaceStore.get("ws-1")).map((frame) => frame.pageId),
    ["page-1"],
  );
});

test("3b: a route file belongs to the deepest app root holding it; no root or no convention is nothing", async () => {
  const data = routeData([nextApp("."), nextApp("apps/web"), nextApp("apps/site", "vite")]);
  assert.deepEqual(writtenAppRoute("apps/web/app/pricing/page.tsx", data), {
    appRoot: "apps/web",
    route: "/pricing",
  });
  assert.deepEqual(writtenAppRoute("app/page.tsx", data), { appRoot: ".", route: "/" });
  assert.equal(
    writtenAppRoute("apps/site/src/pages/about.tsx", data),
    null,
    "a Vite app has no route convention",
  );
  const rootless = routeData([nextApp("apps/web")]);
  assert.equal(writtenAppRoute("docs/app/page.tsx", rootless), null, "a file under no root");
  assert.equal(writtenAppRoute("design/home.html", routeData([nextApp()])), null);
});

test("3d: a route written into a mock app is placed", async (t) => {
  const mock = {
    appRoot: "design-app",
    framework: "vite" as const,
    frameworkLabel: "Vite",
    mock: true as const,
  };
  const data = writtenRouteData({ apps: [], candidates: [mock] }, null);
  assert.deepEqual(data.owners, [{ appRoot: "design-app", framework: "vite", mock: true }]);
  assert.deepEqual(writtenAppRoute("design-app/src/routes/settings.tsx", data), {
    appRoot: "design-app",
    route: "/settings",
  });
  assert.deepEqual(writtenAppRoute("design-app/src/routes/settings-v2.tsx", data), {
    appRoot: "design-app",
    route: "/settings-v2",
  });
  assert.deepEqual(writtenAppRoute("design-app/src/routes/index.tsx", data), {
    appRoot: "design-app",
    route: "/",
  });
  assert.equal(
    writtenAppRoute("design-app/src/routes/$slug.tsx", data),
    null,
    "no dynamic routes in a mock",
  );
  assert.equal(writtenAppRoute("design-app/src/App.tsx", data), null);
  // The same app without the marker is an ordinary Vite app, with no route convention.
  const plain = writtenRouteData({ apps: [], candidates: [{ ...mock, mock: undefined }] }, null);
  assert.equal(writtenAppRoute("design-app/src/routes/settings.tsx", plain), null);
  // The marker on a running app's status counts too.
  const running = writtenRouteData(
    {
      candidates: [],
      apps: [
        {
          workspaceId: "ws-1",
          appRoot: "design-app",
          source: "started",
          framework: "vite",
          frameworkLabel: "Vite",
          phase: "running",
          since: 0,
          revision: 1,
          mock: true,
        },
      ],
    },
    null,
  );
  assert.deepEqual(writtenAppRoute("design-app/src/routes/settings.tsx", running), {
    appRoot: "design-app",
    route: "/settings",
  });

  const { canvases } = await workspaceWith(t);
  assert.deepEqual(await writeRoutes(canvases, ["design-app/src/routes/settings.tsx"], { data }), [
    [1280],
  ]);
  assert.deepEqual(appFramesOf(await canvases.workspaceStore.get("ws-1")), [
    { appRoot: "design-app", route: "/settings", pageId: "page-1" },
  ]);
});

test("3b: a turn reads the app snapshot and canvas.json once, however many writes race", async () => {
  const loads = { count: 0 };
  const turn = createWrittenRouteTurn({
    load: async () => {
      loads.count += 1;
      await new Promise((resolve) => setTimeout(resolve, 5));
      return routeData([nextApp()]);
    },
  });
  const routes = await Promise.all(
    ["app/a/page.tsx", "app/b/page.tsx", "app/c/page.tsx"].map((file) => turn.routeFor(file)),
  );
  assert.deepEqual(
    routes.map((route) => route?.route),
    ["/a", "/b", "/c"],
  );
  assert.equal(loads.count, 1);
  assert.equal(await turn.routeFor("design/home.html"), null);
  assert.equal(loads.count, 1);
});

test("3b: a turn places at most 12 route frames", async (t) => {
  const { canvases } = await workspaceWith(t);
  const files = Array.from({ length: 13 }, (_, index) => `app/p${index}/page.tsx`);
  const added = await writeRoutes(canvases, files);
  assert.equal(added.flat().length, EARLIER_PAGES_LIMIT);
  assert.equal(appFramesOf(await canvases.workspaceStore.get("ws-1")).length, 12);
  assert.ok(
    !appFramesOf(await canvases.workspaceStore.get("ws-1")).some((frame) => frame.route === "/p12"),
    "the 13th places nothing",
  );
});

test("3b: a route placement refused or taken back reports nothing", async (t) => {
  const { canvases } = await workspaceWith(t);
  const refused = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-1"),
    routes: [{ appRoot: ".", route: "/" }],
    shouldSave: () => false,
    broadcast: () => undefined,
    newId: ids(),
  });
  assert.deepEqual(refused.added, []);

  let designMode = true;
  let calls = 0;
  const { store } = canvases;
  const retracted = await placeWrittenPagesOnCanvas({
    ...canvases.via("chat-1"),
    routes: [{ appRoot: ".", route: "/" }],
    store: {
      get: (id, options) => store.get(id, options),
      workspaceIdOf: (id) => store.workspaceIdOf(id),
      update: async (id, mutate, options) => {
        calls += 1;
        const saved = await store.update(id, mutate, options);
        if (calls === 1) designMode = false;
        return saved;
      },
    },
    shouldSave: () => designMode,
    broadcast: () => undefined,
    newId: ids(),
  });
  assert.deepEqual(retracted.added, []);
  assert.deepEqual(
    appFramesOf(await canvases.workspaceStore.get("ws-1")),
    [],
    "the app frame is taken back off",
  );
});

test("pagesWrittenInChat returns only matching non-design/*.html route files, newest last and deduplicated", () => {
  const step = (toolName: string, relativePath: string, status = "completed") => ({
    kind: "tool",
    toolName,
    status,
    producedFile: {
      relativePath,
      operation: toolName === "write_file" ? "written" : "edited",
      bytes: 1,
    },
  });
  const messages = [
    { timeline: null },
    {
      timeline: {
        steps: [
          step("write_file", "app/pricing/page.tsx"),
          step("write_file", "app/about/page.tsx"),
          step("write_file", "design/home.html"),
        ],
      },
    },
    {
      timeline: {
        steps: [
          { kind: "thinking" },
          step("edit_file", "app/pricing/page.tsx"),
          step("write_file", "app/failed/page.tsx", "failed"),
          step("edit_file", "design/about.html"),
        ],
      },
    },
  ];
  const isRouteFile = (file: string) => writtenAppRoute(file, routeData([nextApp()])) !== null;
  assert.deepEqual(pagesWrittenInChat(messages, isRouteFile), [
    "app/about/page.tsx",
    "app/pricing/page.tsx",
  ]);
  assert.deepEqual(
    pagesWrittenInChat(messages, () => true),
    ["app/about/page.tsx", "app/pricing/page.tsx"],
    "design/*.html is always excluded even when predicate accepts everything",
  );
});

// ── 3b (S83): design-mode entry shows the chat's routes, or the app's home ──

const toolStep = (relativePath: string) => ({
  kind: "tool",
  toolName: "write_file",
  status: "completed",
  producedFile: { relativePath, operation: "written", bytes: 1 },
});
const wrote = (...files: string[]) => [{ timeline: { steps: files.map(toolStep) } }];

function liveEntry(
  canvases: ReturnType<typeof canvasesAt>,
  options: {
    target?: "single" | "choose" | "none";
    candidates?: ReturnType<typeof nextApp>[];
    recent?: RecentWrittenPages;
    live?: boolean;
    newId?: () => string;
    /** Runs while entry reads the apps snapshot, as a person acting meanwhile. */
    onSnapshot?: () => void;
  } = {},
) {
  const reported: number[] = [];
  const focused: { chatId: string; pageId: string; frameIds: string[]; focusId?: number }[] = [];
  const candidates = options.candidates ?? [nextApp()];
  const enter = createDesignEntry({
    store: canvases.store,
    views: canvases.views,
    recent: options.recent ?? new RecentWrittenPages(),
    pending: new PendingEntries(),
    titleFollow: { follow: async () => undefined },
    isLive: async (chatIds) => new Set(chatIds),
    designModeOn: async () => true,
    broadcast: () => undefined,
    focus: (request) => focused.push(request),
    newId: options.newId ?? ids(),
    ...(options.live === false
      ? {}
      : {
          live: {
            snapshot: async (workspaceId: string) => {
              options.onSnapshot?.();
              return {
                workspaceId,
                target: options.target ?? "single",
                apps: [],
                candidates,
                chosen: [],
              };
            },
            readConfig: async () => null,
            onAppFrameAdded: (width: number) => reported.push(width),
          },
        }),
  });
  return { enter, reported, focused };
}

test("entry places the chat's route files and leaves its design/ pages off", async (t) => {
  const { workspaceRoot, canvases } = await workspaceWith(t, ["home.html"]);
  const { enter, reported } = liveEntry(canvases);
  await enter(
    { id: "chat-1", title: "Chat", messages: wrote("app/pricing/page.tsx", "design/home.html") },
    workspaceRoot,
  );
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(
    doc.frames.map((frame) => frame.kind),
    ["app"],
    "no file frame for the design/ page (S114, S382)",
  );
  assert.deepEqual(
    appFramesOf(doc).map((frame) => frame.route),
    ["/pricing"],
  );
  assert.deepEqual(reported, [1280]);
});

test("a chat that wrote only design/ pages gets the single app's / instead", async (t) => {
  const { workspaceRoot, canvases } = await workspaceWith(t, ["home.html"]);
  const { enter } = liveEntry(canvases);
  await enter({ id: "chat-1", title: "Chat", messages: wrote("design/home.html") }, workspaceRoot);
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(
    doc.frames.map((frame) => frame.kind),
    ["app"],
  );
  assert.deepEqual(
    appFramesOf(doc).map((frame) => frame.route),
    ["/"],
  );
});

test("without live (AIDEN_DESIGN_LIVE=0), entry claims and focuses the chat's page and places no design/*.html pages", async (t) => {
  const { workspaceRoot, canvases } = await workspaceWith(t, ["home.html"]);
  const { enter, focused } = liveEntry(canvases, { live: false });
  await enter(
    { id: "chat-1", title: "Chat", messages: wrote("design/home.html", "app/pricing/page.tsx") },
    workspaceRoot,
  );
  const doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(doc.chatPages, { "chat-1": "page-1" });
  assert.deepEqual(doc.frames, [], "neither design/*.html nor routes auto-place when live is off");
  assert.equal(focused.length, 1);
  assert.equal(focused[0]?.pageId, "page-1");
});

test("3b: a chat that moves while entry reads its apps places nothing from the workspace it left, in either canvas", async (t) => {
  const { workspaceRoot, canvases } = await workspaceWith(t);
  let workspace = "ws-1";
  const store = new DesignChatCanvases({
    store: canvases.workspaceStore,
    workspaceIdOf: async () => workspace,
  });
  const moving = { ...canvases, store };
  const { enter, reported } = liveEntry(moving, { onSnapshot: () => (workspace = "ws-2") });
  await enter(
    { id: "chat-1", title: "Chat", messages: wrote("app/pricing/page.tsx") },
    workspaceRoot,
  );
  assert.deepEqual(
    appFramesOf(await canvases.workspaceStore.get("ws-1")),
    [],
    "nothing in the canvas it left",
  );
  assert.deepEqual(
    appFramesOf(await canvases.workspaceStore.get("ws-2")),
    [],
    "nor ws-1's routes in the canvas it moved to",
  );
  assert.deepEqual(reported, []);
});

test("entry takes the newest 12 routes of the timeline, and no pages", async (t) => {
  const pages = Array.from({ length: 10 }, (_, index) => `p${index}.html`);
  const { workspaceRoot, canvases } = await workspaceWith(t, pages);
  // Oldest first: routes r0 … r12 with a page after every other one.
  const timeline = Array.from({ length: 13 }, (_, index) => [
    `app/r${index}/page.tsx`,
    ...(index % 2 === 0 && index / 2 < 10 ? [`design/p${index / 2}.html`] : []),
  ]).flat();
  const { enter } = liveEntry(canvases);
  await enter({ id: "chat-1", title: "Chat", messages: wrote(...timeline) }, workspaceRoot);
  const doc = await canvases.workspaceStore.get("ws-1");
  const shown = doc.frames.map((frame) => (frame.kind === "app" ? frame.route : frame.path)).sort();
  assert.deepEqual(
    shown,
    Array.from({ length: 12 }, (_, index) => `/r${index + 1}`).sort(),
    "r0 is the oldest and stays off",
  );
});

test("3b: a chat that wrote nothing in a single-app workspace gets the app's / on its empty page", async (t) => {
  const { workspaceRoot, canvases } = await workspaceWith(t);
  const first = liveEntry(canvases);
  await first.enter({ id: "chat-1", title: "A", messages: [] }, workspaceRoot);
  let doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(appFramesOf(doc), [{ appRoot: ".", route: "/", pageId: "page-1" }]);
  assert.deepEqual(first.reported, [1280]);

  // Chat B gets a page of its own, and its own /, though A's page shows / already.
  const second = liveEntry(canvases, { newId: () => "page-b" });
  await second.enter({ id: "chat-2", title: "B", messages: [] }, workspaceRoot);
  doc = await canvases.workspaceStore.get("ws-1");
  assert.deepEqual(
    appFramesOf(doc)
      .map((frame) => frame.pageId)
      .sort(),
    ["page-1", "page-b"],
  );

  // Entering again with a frame already there adds nothing.
  await liveEntry(canvases).enter({ id: "chat-1", title: "A", messages: [] }, workspaceRoot);
  assert.equal(appFramesOf(await canvases.workspaceStore.get("ws-1")).length, 2);
});

test("3b: no / when the page holds a note, the app has several roots or none, or the person removed it", async (t) => {
  const noted = await workspaceWith(t);
  await noted.canvases.store.update("chat-1", (doc) => withNoteFrame(doc));
  await liveEntry(noted.canvases).enter(
    { id: "chat-1", title: "A", messages: [] },
    noted.workspaceRoot,
  );
  assert.deepEqual(appFramesOf(await noted.canvases.workspaceStore.get("ws-1")), []);

  for (const target of ["choose", "none"] as const) {
    const other = await workspaceWith(t);
    await liveEntry(other.canvases, {
      target,
      candidates: [nextApp("apps/a"), nextApp("apps/b")],
    }).enter({ id: "chat-1", title: "A", messages: [] }, other.workspaceRoot);
    assert.deepEqual(appFramesOf(await other.canvases.workspaceStore.get("ws-1")), [], target);
  }

  const removed = await workspaceWith(t);
  await liveEntry(removed.canvases).enter(
    { id: "chat-1", title: "A", messages: [] },
    removed.workspaceRoot,
  );
  const placed = await removed.canvases.workspaceStore.get("ws-1");
  await removed.canvases.workspaceStore.save("ws-1", { ...placed, frames: [] }, placed.revision);
  await liveEntry(removed.canvases).enter(
    { id: "chat-1", title: "A", messages: [] },
    removed.workspaceRoot,
  );
  assert.deepEqual(appFramesOf(await removed.canvases.workspaceStore.get("ws-1")), []);
});

test("3b: a forgotten run's route files aren't placed; without live, route files never are", async (t) => {
  const { workspaceRoot, canvases } = await workspaceWith(t);
  const recent = new RecentWrittenPages();
  recent.note("chat-1", "app/pricing/page.tsx");
  recent.forget("chat-1");
  // A note keeps the page non-empty, so no / fallback hides the answer.
  await canvases.store.update("chat-1", (doc) => withNoteFrame(doc));
  await liveEntry(canvases, { recent }).enter(
    { id: "chat-1", title: "A", messages: [] },
    workspaceRoot,
  );
  assert.deepEqual(appFramesOf(await canvases.workspaceStore.get("ws-1")), []);

  const off = await workspaceWith(t);
  await liveEntry(off.canvases, { live: false }).enter(
    { id: "chat-1", title: "A", messages: wrote("app/pricing/page.tsx") },
    off.workspaceRoot,
  );
  assert.deepEqual(appFramesOf(await off.canvases.workspaceStore.get("ws-1")), []);
});

function withNoteFrame(doc: DesignCanvas): DesignCanvas {
  return {
    ...doc,
    frames: [
      ...doc.frames,
      {
        id: "note",
        kind: "note",
        title: "Note",
        text: "hi",
        x: 0,
        y: 0,
        w: 200,
        h: 120,
        pageId: "page-1",
        createdBy: "person",
      },
    ],
  };
}

test("3d: a route written after a scaffold in the same turn is placed once the turn resets", async () => {
  const mockData = writtenRouteData(
    {
      apps: [],
      candidates: [
        {
          appRoot: "design-app",
          framework: "vite",
          frameworkLabel: "Vite",
          script: "dev",
          mock: true,
        },
      ],
    },
    null,
  );
  let scaffoldedYet = false;
  let loads = 0;
  const turn = createWrittenRouteTurn({
    load: async () => {
      loads += 1;
      return scaffoldedYet ? mockData : writtenRouteData({ apps: [], candidates: [] }, null);
    },
  });
  // A write before the scaffold loads the workspace with no apps.
  assert.equal(await turn.routeFor("notes/todo.tsx"), null);
  scaffoldedYet = true;
  assert.equal(
    await turn.routeFor("design-app/src/routes/settings.tsx"),
    null,
    "the turn's first read is kept",
  );
  turn.reset();
  assert.deepEqual(await turn.routeFor("design-app/src/routes/settings.tsx"), {
    appRoot: "design-app",
    route: "/settings",
  });
  assert.equal(loads, 2);
});

// ── 3d / Phase 7 (S114, S382): where a write goes ──

const wroteFile = (relativePath: string, operation: "written" | "edited" = "written") => ({
  producedFile: { relativePath, operation, bytes: 1 },
});

test("routeWrittenFile sends design/*.html to inspectPage only and route files to placeRoute only", () => {
  const calls: string[] = [];
  const sinks = {
    inspectPage: (file: string) => calls.push(`inspect ${file}`),
    placeRoute: (file: string) => calls.push(`route ${file}`),
  };
  routeWrittenFile("write_file", wroteFile("design-app/src/routes/settings.tsx"), sinks);
  routeWrittenFile("write_file", wroteFile("design/home.html"), sinks);
  routeWrittenFile("edit_file", wroteFile("design/about.html", "edited"), sinks);
  routeWrittenFile("write_file", wroteFile("notes/todo.md"), { inspectPage: sinks.inspectPage });
  routeWrittenFile("read_file", wroteFile("design/home.html"), sinks);
  assert.deepEqual(calls, [
    "route design-app/src/routes/settings.tsx",
    "inspect design/home.html",
    "inspect design/about.html",
  ]);
});

test("editing a design/ page a manually placed file frame shows attaches a check report and places nothing; one no frame shows gets none", async () => {
  const doc: DesignCanvas = {
    ...emptyDesignCanvas(),
    frames: [
      {
        id: "f-home",
        kind: "file",
        path: "design/home.html",
        title: "Home",
        x: 0,
        y: 0,
        w: 1280,
        h: 800,
        pageId: "page-1",
        createdBy: "person",
      } as DesignFrame,
    ],
  };
  const inspected: string[] = [];
  const inspector = createWrittenPageInspector({
    inspect: async (relativePath) => {
      inspected.push(relativePath);
      const frame = frameShowingDesignPage(doc, relativePath, "page-1");
      return frame ? { frameId: frame.id, findings: ["The page overflows sideways."] } : null;
    },
    onError: () => undefined,
  });
  const placed: string[] = [];
  const sinks = {
    inspectPage: (file: string) => inspector.written(file),
    placeRoute: (file: string) => placed.push(file),
  };
  routeWrittenFile("edit_file", wroteFile("design/home.html", "edited"), sinks);
  routeWrittenFile("write_file", wroteFile("design/other.html"), sinks);
  const reports = await inspector.take(1_000);
  assert.deepEqual(inspected, ["design/home.html", "design/other.html"]);
  assert.deepEqual(
    reports.map((report) => [report.path, report.frameId]),
    [["design/home.html", "f-home"]],
  );
  assert.deepEqual(placed, [], "nothing lands");
  assert.deepEqual(
    doc.frames.map((frame) => frame.id),
    ["f-home"],
  );
});

// ── 5c (S332): a written direction route joins its original's set ──

const liveFrame = (id: string, route: string, extra: Partial<DesignFrame> = {}): DesignFrame => ({
  id,
  kind: "app",
  title: route,
  appRoot: ".",
  route,
  viewport: { width: 1280, height: 800 },
  scale: 0.5,
  x: 100,
  y: 200,
  w: 640,
  h: 436,
  pageId: "page-1",
  createdBy: "aiden",
  ...extra,
});

const writtenOn = (doc: DesignCanvas, routes: { appRoot: string; route: string }[]) =>
  placeWrittenAppRoutes(doc, routes, ids(), onPage("page-1"));

const placedRoute = (doc: DesignCanvas, route: string) =>
  doc.frames.find((frame) => frame.kind === "app" && frame.route === route)!;

test("5c: a written src/routes/pricing-v2.tsx with /pricing on the turn's page lands right of it in its set, labelled v2", async (t) => {
  const { canvases } = await workspaceWith(t);
  await canvases.store.update("chat-1", (doc) => ({
    ...doc,
    frames: [liveFrame("original", "/pricing", { appRoot: "design-app" })],
  }));
  const mock = {
    appRoot: "design-app",
    framework: "vite" as const,
    frameworkLabel: "Vite",
    mock: true as const,
  };
  const data = writtenRouteData({ apps: [], candidates: [mock] }, null);
  assert.deepEqual(
    await writeRoutes(canvases, ["design-app/src/routes/pricing-v2.tsx"], { data }),
    [[1280]],
  );
  const doc = await canvases.workspaceStore.get("ws-1");
  const original = doc.frames.find((frame) => frame.id === "original")!;
  const v2 = placedRoute(doc, "/pricing-v2");
  assert.equal(v2.variantOf, "original");
  assert.equal(v2.label, "v2");
  assert.equal(v2.createdBy, "aiden");
  assert.deepEqual({ x: v2.x, y: v2.y }, { x: original.x + original.w + 64, y: original.y });
  assert.ok(original.groupId, "the original is grouped now");
  assert.equal(v2.groupId, original.groupId);
});

test("5c: with /pricing locked, or on another page only, a written /pricing-v2 lands as a plain frame", () => {
  for (const original of [
    liveFrame("o", "/pricing", { locked: true }),
    liveFrame("o", "/pricing", { pageId: "page-2" }),
  ]) {
    const doc: DesignCanvas = {
      ...canvas([original]),
      pages: [...emptyDesignCanvas().pages, { id: "page-2", name: "Two" }],
    };
    const { doc: next, placedIds } = writtenOn(doc, [{ appRoot: ".", route: "/pricing-v2" }]);
    assert.equal(placedIds.length, 1, "the route is never lost");
    const v2 = placedRoute(next, "/pricing-v2");
    assert.equal(v2.pageId, "page-1");
    assert.equal(v2.variantOf, undefined);
    assert.equal(v2.groupId, undefined);
    assert.equal(v2.label, undefined);
    assert.equal(next.frames.filter((frame) => frame.kind === "group").length, 0);
  }
});

test("5c: a written /pricing-v2 for another app root isn't joined", () => {
  const { doc } = writtenOn(canvas([liveFrame("o", "/pricing")]), [
    { appRoot: "apps/admin", route: "/pricing-v2" },
  ]);
  const v2 = placedRoute(doc, "/pricing-v2");
  assert.equal(v2.appRoot, "apps/admin");
  assert.equal(v2.variantOf, undefined);
  assert.equal(v2.groupId, undefined);
});

test("5c: three written directions in one turn land v2, v3, v4 in order in one group", () => {
  const { doc, placedIds } = writtenOn(canvas([liveFrame("o", "/pricing")]), [
    { appRoot: ".", route: "/pricing-v2" },
    { appRoot: ".", route: "/pricing-v3" },
    { appRoot: ".", route: "/pricing-v4" },
  ]);
  assert.equal(placedIds.length, 3);
  const directions = ["/pricing-v2", "/pricing-v3", "/pricing-v4"].map((route) =>
    placedRoute(doc, route),
  );
  assert.deepEqual(
    directions.map((frame) => frame.label),
    ["v2", "v3", "v4"],
  );
  assert.ok(directions.every((frame) => frame.variantOf === "o"));
  for (let index = 1; index < directions.length; index += 1) {
    assert.equal(
      directions[index]!.x,
      directions[index - 1]!.x + directions[index - 1]!.w + 64,
      `v${index + 2} is right of v${index + 1}`,
    );
  }
  const groups = doc.frames.filter((frame) => frame.kind === "group");
  assert.equal(groups.length, 1);
  assert.ok(
    [doc.frames.find((frame) => frame.id === "o")!, ...directions].every(
      (frame) => frame.groupId === groups[0]!.id,
    ),
  );
});

test("5c: a written /pricing-v3 with only /pricing-v2 on the page lands as a plain frame, not under the copy", () => {
  const { doc } = writtenOn(canvas([liveFrame("copy", "/pricing-v2")]), [
    { appRoot: ".", route: "/pricing-v3" },
  ]);
  const v3 = placedRoute(doc, "/pricing-v3");
  assert.equal(v3.variantOf, undefined);
  assert.equal(v3.groupId, undefined);
  assert.equal(v3.label, undefined);
});

test("6a (S399, S410, M7): placeWrittenComponentCards places newly exported cards once, groups multi-export files, and skips removedComponentCards", async () => {
  const { placeWrittenComponentCards } = await import("./written-pages.js");
  const { componentCardKey } =
    await import("../../../renderer/shared/design-canvas/component-frame.js");
  const base = canvas([]);
  const first = placeWrittenComponentCards(
    base,
    [
      {
        appRoot: ".",
        componentFile: "src/Button.canvas.tsx",
        exportName: "Primary",
        groupTitle: "Buttons",
      },
      {
        appRoot: ".",
        componentFile: "src/Button.canvas.tsx",
        exportName: "Secondary",
        groupTitle: "Buttons",
      },
    ],
    ids(),
  );
  assert.equal(first.placedIds.length, 2);
  assert.equal(first.doc.frames.filter((f) => f.kind === "group").length, 1);

  // Second pass with same cards is a no-op
  const second = placeWrittenComponentCards(
    first.doc,
    [{ appRoot: ".", componentFile: "src/Button.canvas.tsx", exportName: "Primary" }],
    ids(),
  );
  assert.equal(second.placedIds.length, 0);

  // Person removed Secondary -> skipped unless evenIfRemoved
  const withRemoved = {
    ...base,
    removedComponentCards: [componentCardKey(".", "src/Button.canvas.tsx", "Secondary")],
  };
  const third = placeWrittenComponentCards(
    withRemoved,
    [
      { appRoot: ".", componentFile: "src/Button.canvas.tsx", exportName: "Primary" },
      { appRoot: ".", componentFile: "src/Button.canvas.tsx", exportName: "Secondary" },
    ],
    ids(),
  );
  assert.equal(third.placedIds.length, 1);
  assert.equal(third.doc.frames.find((f) => f.id === third.placedIds[0])?.exportName, "Primary");
});
