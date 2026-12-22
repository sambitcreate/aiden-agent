// Main's record of each chat's canvas view: what Aiden's tools read as the
// page on screen, kept after the canvas unmounts and across restarts.

import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, stat, writeFile, mkdir } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import {
  DESIGN_CANVAS_LIMITS,
  emptyDesignCanvas,
  type DesignCanvas,
} from "../../../renderer/shared/design-canvas/schema.js";
import type { DesignChatView } from "../../../renderer/shared/design-canvas/view.js";
import {
  closeLazyIpcGroups,
  createIpcCaptureScope,
  createLazyIpcGroup,
  type IpcInvokeHandler,
} from "../../handlers/lazy-ipc-core.js";
import { createLoadedSubsystemRegistry } from "../../loaded-subsystems.js";
import { createDesignCanvasCarry } from "./carry.js";
import { createDesignChatCleanup, createDesignWorkspaceCleanup } from "./cleanup.js";
import { createDesignCanvasLoader, trackDesignCanvasViewHandlers } from "./lazy-main.js";
import { withDeadline } from "../quit-barrier.js";
import { DesignCanvasStore } from "./store.js";
import { DesignCanvasViews, designTurnPages } from "./views.js";

const view = (pageId: string, x = 0): DesignChatView => ({
  pageId,
  viewport: { x, y: 0, zoom: 1 },
});

async function tempRoot(t: { after(fn: () => Promise<void>): void }): Promise<string> {
  const root = await mkdtemp(path.join(tmpdir(), "aiden-design-views-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  return root;
}

function docWith(...pageIds: string[]): DesignCanvas {
  return { ...emptyDesignCanvas(), pages: pageIds.map((id) => ({ id, name: id })) };
}

test("mounted counts only mounted canvases on that workspace", async () => {
  const views = new DesignCanvasViews();
  await views.report("chat-a", "ws-1", view("page-1"), 0);
  await views.report("chat-b", "ws-1", view("page-1"), 0);
  await views.report("chat-c", "ws-2", view("page-1"), 0);
  assert.equal(views.mounted("ws-1"), 2);
  assert.equal(views.mounted("ws-2"), 1);
  views.unmount("chat-b");
  assert.equal(views.mounted("ws-1"), 1);
  assert.equal(views.mounted("ws-3"), 0);
  // Aiden showing a page for a chat with no canvas open does not count as one.
  await views.showPage("chat-d", "ws-3", "page-2");
  assert.equal(views.mounted("ws-3"), 0);
});

test("unmount keeps the last page and viewport, and forget drops the chat", async () => {
  const views = new DesignCanvasViews();
  await views.report("chat-a", "ws-1", view("p2", 40), 0);
  views.unmount("chat-a");
  assert.deepEqual(await views.get("chat-a", "ws-1"), view("p2", 40));
  await views.forget("chat-a", "ws-1");
  assert.equal(await views.get("chat-a", "ws-1"), undefined);
  assert.equal(await views.kept("chat-a", "ws-1"), undefined);
  // An unmount for a chat main never heard of is nothing.
  views.unmount("never");
  assert.equal(await views.get("never", "ws-1"), undefined);
});

test("switching chats A to B to A in one window restores A's kept page", async () => {
  const views = new DesignCanvasViews();
  await views.report("chat-a", "ws-1", view("pricing", 120), 0);
  views.unmount("chat-a");
  await views.report("chat-b", "ws-1", view("page-1"), 0);
  views.unmount("chat-b");
  assert.deepEqual(await views.kept("chat-a", "ws-1"), {
    pageId: "pricing",
    viewport: { x: 120, y: 0, zoom: 1 },
    focusId: 0,
    viewports: { pricing: { x: 120, y: 0, zoom: 1 } },
  });
});

test("Aiden showing a page counts at once and takes that page's own viewport", async () => {
  const views = new DesignCanvasViews();
  assert.equal(await views.showPage("chat-a", "ws-1", "p2"), 1);
  assert.deepEqual(await views.get("chat-a", "ws-1"), {
    pageId: "p2",
    viewport: { x: 0, y: 0, zoom: 1 },
  });
  await views.report("chat-a", "ws-1", { ...view("p2", 30), size: { w: 900, h: 600 } }, 1);
  await views.report("chat-a", "ws-1", { ...view("p3", 70), size: { w: 900, h: 600 } }, 1);
  // Back to P2: the canvas looks where the person last looked at P2, at its size.
  assert.equal(await views.showPage("chat-a", "ws-1", "p2"), 2);
  assert.deepEqual(await views.get("chat-a", "ws-1"), {
    ...view("p2", 30),
    size: { w: 900, h: 600 },
  });
  // A page never looked at opens at the fresh viewport.
  await views.showPage("chat-a", "ws-1", "p9");
  assert.deepEqual((await views.get("chat-a", "ws-1"))?.viewport, { x: 0, y: 0, zoom: 1 });
});

test("a report echoing an older focusId is ignored, and one that applied the latest is taken", async () => {
  const views = new DesignCanvasViews();
  await views.report("chat-a", "ws-1", view("page-1"), 0);
  const focusId = await views.showPage("chat-a", "ws-1", "p2");
  // The renderer had not applied Aiden's page yet when it reported this pan.
  await views.report("chat-a", "ws-1", view("page-1", 500), focusId - 1);
  assert.equal((await views.get("chat-a", "ws-1"))?.pageId, "p2");
  assert.equal(views.mounted("ws-1"), 1, "an ignored report still says the canvas is open");
  // Once the renderer applied it, its reports are the view again.
  await views.report("chat-a", "ws-1", view("p2", 80), focusId);
  assert.deepEqual(await views.get("chat-a", "ws-1"), view("p2", 80));
  assert.deepEqual(await views.kept("chat-a", "ws-1"), {
    pageId: "p2",
    viewport: { x: 80, y: 0, zoom: 1 },
    focusId,
    viewports: { "page-1": { x: 0, y: 0, zoom: 1 }, p2: { x: 80, y: 0, zoom: 1 } },
  });
});

test("when the window goes, every view is unmounted and every page kept", async () => {
  const views = new DesignCanvasViews();
  await views.report("chat-a", "ws-1", view("p2"), 0);
  await views.report("chat-b", "ws-2", view("p3"), 0);
  views.unmountAll();
  assert.equal(views.mounted("ws-1"), 0);
  assert.equal(views.mounted("ws-2"), 0);
  assert.equal((await views.get("chat-a", "ws-1"))?.pageId, "p2");
  assert.equal((await views.get("chat-b", "ws-2"))?.pageId, "p3");
});

test("pageIdsOf lists other chats' kept pages, not the asking chat's, and reads them from the file after a restart", async (t) => {
  const root = await tempRoot(t);
  const before = new DesignCanvasViews({ root: () => root });
  await before.report("chat-a", "ws-1", view("page-1"), 0);
  await before.report("chat-b", "ws-1", view("page-2"), 0);
  await before.showPage("chat-c", "ws-1", "page-3");
  await before.report("chat-d", "ws-2", view("page-4"), 0);
  assert.deepEqual([...(await before.pageIdsOf("ws-1", "chat-a"))].sort(), ["page-2", "page-3"]);
  await before.flush();

  const after = new DesignCanvasViews({ root: () => root });
  assert.deepEqual([...(await after.pageIdsOf("ws-1", "chat-b"))].sort(), ["page-1", "page-3"]);
  assert.deepEqual([...(await after.pageIdsOf("ws-3", "chat-a"))], []);
});

test("views survive a restart: a new instance on the same root reads the page, viewports and focusId", async (t) => {
  const root = await tempRoot(t);
  const before = new DesignCanvasViews({ root: () => root });
  await before.report("chat-a", "ws-1", { ...view("p1", 15), size: { w: 640, h: 480 } }, 0);
  await before.report("chat-a", "ws-1", view("p2", 25), 0);
  await before.showPage("chat-a", "ws-1", "p1");
  await before.flush();
  const stored = JSON.parse(await readFile(path.join(root, "ws-1.json"), "utf8")) as Record<
    string,
    unknown
  >;
  assert.equal(
    "mounted" in (stored["chat-a"] as object),
    false,
    "whether a canvas is open is not stored",
  );
  assert.equal((await stat(path.join(root, "ws-1.json"))).mode & 0o777, 0o600);

  const after = new DesignCanvasViews({ root: () => root });
  assert.equal(after.mounted("ws-1"), 0);
  // Every page's viewport comes back, so switching pages in the canvas opens each where it was left.
  assert.deepEqual(await after.kept("chat-a", "ws-1"), {
    pageId: "p1",
    viewport: { x: 15, y: 0, zoom: 1 },
    focusId: 1,
    viewports: { p1: { x: 15, y: 0, zoom: 1 }, p2: { x: 25, y: 0, zoom: 1 } },
  });
  await after.showPage("chat-a", "ws-1", "p2");
  assert.deepEqual((await after.get("chat-a", "ws-1"))?.viewport, { x: 25, y: 0, zoom: 1 });
});

test("changes are written once after a quiet second, not on every report", async (t) => {
  const root = await tempRoot(t);
  const writes: unknown[] = [];
  const views = new DesignCanvasViews({
    root: () => root,
    writeJson: async (_file, value) => {
      writes.push(value);
    },
  });
  for (let x = 0; x < 20; x += 1) await views.report("chat-a", "ws-1", view("p1", x), 0);
  assert.equal(writes.length, 0, "nothing is written straight away");
  await views.flush();
  assert.equal(writes.length, 1);
  assert.deepEqual(writes[0], {
    "chat-a": { pageId: "p1", viewports: { p1: { x: 19, y: 0, zoom: 1 } }, focusId: 0 },
  });
  await views.flush();
  assert.equal(writes.length, 1, "nothing changed, so nothing more is written");
});

test("a missing or corrupt views file reads as empty, and junk entries are dropped", async (t) => {
  const root = await tempRoot(t);
  await writeFile(path.join(root, "ws-1.json"), "{not json");
  await writeFile(
    path.join(root, "ws-2.json"),
    JSON.stringify({
      "chat-a": { pageId: "p1", viewports: { p1: { x: 5, y: 6, zoom: 99 } }, focusId: 3 },
      "chat-b": { pageId: "", viewports: {}, focusId: 0 },
      "chat-c": { pageId: "p1", viewports: { p1: { x: "far" } }, focusId: -1 },
      "../x": { pageId: "p1", viewports: {}, focusId: 0 },
    }),
  );
  const views = new DesignCanvasViews({ root: () => root });
  assert.equal(await views.get("chat-a", "ws-1"), undefined);
  assert.equal(await views.get("chat-a", "ws-0"), undefined, "no file at all");
  assert.deepEqual(await views.kept("chat-a", "ws-2"), {
    pageId: "p1",
    viewport: { x: 5, y: 6, zoom: DESIGN_CANVAS_LIMITS.maxZoom },
    focusId: 3,
    viewports: { p1: { x: 5, y: 6, zoom: DESIGN_CANVAS_LIMITS.maxZoom } },
  });
  assert.equal(await views.get("chat-b", "ws-2"), undefined);
  assert.deepEqual(await views.kept("chat-c", "ws-2"), {
    pageId: "p1",
    viewport: { x: 0, y: 0, zoom: 1 },
    focusId: 0,
    viewports: {},
  });
});

test("a chat keeps at most one viewport per page limit, dropping the longest unvisited", async () => {
  const writes: Array<Record<string, { viewports: Record<string, unknown> }>> = [];
  const views = new DesignCanvasViews({
    root: () => "/unused",
    writeJson: async (_file, value) => {
      writes.push(value as (typeof writes)[number]);
    },
  });
  for (let page = 0; page <= DESIGN_CANVAS_LIMITS.pages; page += 1) {
    await views.report("chat-a", "ws-1", view(`p${page}`), 0);
  }
  await views.flush();
  const viewports = Object.keys(writes[0]!["chat-a"]!.viewports);
  assert.equal(viewports.length, DESIGN_CANVAS_LIMITS.pages);
  assert.equal(viewports.includes("p0"), false, "the first page visited went first");
  assert.equal(viewports.includes(`p${DESIGN_CANVAS_LIMITS.pages}`), true);
});

test("removing a workspace deletes its views file, and nothing writes it back", async (t) => {
  const root = await tempRoot(t);
  const views = new DesignCanvasViews({ root: () => root });
  await views.report("chat-a", "ws-1", view("p1"), 0);
  await views.flush();
  await views.report("chat-a", "ws-1", view("p1", 9), 0);
  await views.removeWorkspace("ws-1");
  await views.flush();
  await assert.rejects(stat(path.join(root, "ws-1.json")), { code: "ENOENT" });
  assert.equal(views.mounted("ws-1"), 0);
  await views.report("chat-a", "ws-1", view("p1"), 0);
  await views.flush();
  await assert.rejects(stat(path.join(root, "ws-1.json")), { code: "ENOENT" });
});

test("forget drops the chat from its workspace's file", async (t) => {
  const root = await tempRoot(t);
  await mkdir(root, { recursive: true });
  const views = new DesignCanvasViews({ root: () => root });
  await views.report("chat-a", "ws-1", view("p1"), 0);
  await views.report("chat-b", "ws-1", view("p2"), 0);
  await views.forget("chat-a", "ws-1");
  await views.flush();
  const stored = JSON.parse(await readFile(path.join(root, "ws-1.json"), "utf8")) as Record<
    string,
    unknown
  >;
  assert.deepEqual(Object.keys(stored), ["chat-b"]);
});

test("workspace ids that are not workspace ids are refused", async () => {
  const views = new DesignCanvasViews({ root: () => "/unused" });
  await assert.rejects(views.get("chat-a", "../ws"), /Invalid workspace id/u);
  await assert.rejects(views.report("chat-a", "ws/1", view("p1"), 0), /Invalid workspace id/u);
});

test("a turn's page: what Aiden showed this turn, then the message's page, then the kept page, then the first", async () => {
  const views = new DesignCanvasViews();
  const doc = docWith("p1", "p2", "p3");
  // Nothing known: the first page, at the message's size.
  const fresh = designTurnPages({
    views,
    chatId: "chat-a",
    message: { selection: [], viewSize: { w: 500, h: 400 } },
  });
  assert.deepEqual(await fresh.view(doc, "ws-1"), {
    pageId: "p1",
    viewport: { x: 0, y: 0, zoom: 1 },
    size: { w: 500, h: 400 },
  });

  await views.report("chat-a", "ws-1", { ...view("p2", 30), size: { w: 900, h: 600 } }, 0);
  await views.report("chat-a", "ws-1", view("p3", 60), 0);
  // The kept page.
  assert.equal((await designTurnPages({ views, chatId: "chat-a" }).view(doc, "ws-1")).pageId, "p3");
  // The message's page beats the kept one, and is looked at from its own viewport.
  const turn = designTurnPages({
    views,
    chatId: "chat-a",
    message: { selection: [], pageId: "p2" },
  });
  assert.deepEqual(await turn.view(doc, "ws-1"), {
    pageId: "p2",
    viewport: { x: 30, y: 0, zoom: 1 },
  });
  // A page Aiden showed this turn beats the message's.
  const focusId = await turn.show("ws-1", "p1");
  assert.equal(focusId, 1);
  assert.equal((await turn.view(doc, "ws-1")).pageId, "p1");
  // A page that no longer exists falls through to the next.
  assert.equal((await turn.view(docWith("p2", "p3"), "ws-1")).pageId, "p2");
  assert.equal((await turn.view(docWith("p9"), "ws-1")).pageId, "p9");
});

test("with no view, a turn works on the chat's claimed page", async () => {
  const views = new DesignCanvasViews();
  const doc = { ...docWith("p1", "p2", "p3"), chatPages: { "chat-a": "p3", "chat-b": "p2" } };
  assert.equal((await designTurnPages({ views, chatId: "chat-a" }).view(doc, "ws-1")).pageId, "p3");
  assert.equal((await designTurnPages({ chatId: "chat-b" }).view(doc, "ws-1")).pageId, "p2");
  assert.equal(
    (await designTurnPages({ views, chatId: "chat-c" }).view(doc, "ws-1")).pageId,
    "p1",
    "no claim: the first page",
  );
});

test("when the view's page is gone, a turn works on the claim before the first page", async () => {
  const views = new DesignCanvasViews();
  await views.report("chat-a", "ws-1", view("deleted"), 0);
  const doc = { ...docWith("p1", "p2"), chatPages: { "chat-a": "p2" } };
  assert.equal((await designTurnPages({ views, chatId: "chat-a" }).view(doc, "ws-1")).pageId, "p2");
  // A claim on a page that is gone too falls through to the first page.
  assert.equal(
    (
      await designTurnPages({ views, chatId: "chat-a" }).view(
        { ...doc, chatPages: { "chat-a": "gone" } },
        "ws-1",
      )
    ).pageId,
    "p1",
  );
});

test("the view still wins over the claim", async () => {
  const views = new DesignCanvasViews();
  await views.report("chat-a", "ws-1", view("p1"), 0);
  const doc = { ...docWith("p1", "p2"), chatPages: { "chat-a": "p2" } };
  assert.equal((await designTurnPages({ views, chatId: "chat-a" }).view(doc, "ws-1")).pageId, "p1");
});

test("a turn without the registry still follows its own shown page", async () => {
  const doc = docWith("p1", "p2");
  const turn = designTurnPages({ chatId: "chat-a" });
  assert.equal((await turn.view(doc, "ws-1")).pageId, "p1");
  assert.equal(await turn.show("ws-1", "p2"), undefined);
  assert.equal((await turn.view(doc, "ws-1")).pageId, "p2");
});

// ── Visible presence (2b): a canvas counts only while its pane and window are shown ──

function presenceLog(views: DesignCanvasViews) {
  const fired: Array<[string, number]> = [];
  const stop = views.onPresence((workspaceId, count) => fired.push([workspaceId, count]));
  return { fired, stop };
}

test("onPresence fires with the workspace's visible count on mount, visibility change, unmount and unmountAll", async () => {
  const views = new DesignCanvasViews();
  const { fired } = presenceLog(views);
  await views.report("chat-a", "ws-1", view("page-1"), 0, true);
  await views.report("chat-b", "ws-1", view("page-1"), 0, true);
  assert.equal(views.visible("ws-1"), 2);
  await views.report("chat-a", "ws-1", view("page-1"), 0, false);
  views.unmount("chat-b");
  await views.report("chat-b", "ws-1", view("page-1"), 0, true);
  views.unmountAll();
  assert.deepEqual(fired, [
    ["ws-1", 1],
    ["ws-1", 2],
    ["ws-1", 1],
    ["ws-1", 0],
    ["ws-1", 1],
    ["ws-1", 0],
  ]);
  assert.equal(views.visible("ws-1"), 0);
});

test("a hidden mounted canvas doesn't count", async () => {
  const views = new DesignCanvasViews();
  await views.report("chat-a", "ws-1", view("page-1"), 0, false);
  assert.equal(views.mounted("ws-1"), 1);
  assert.equal(views.visible("ws-1"), 0);
  // A report without visibility (an older renderer) counts as hidden.
  await views.report("chat-b", "ws-1", view("page-1"), 0);
  assert.equal(views.visible("ws-1"), 0);
});

test("a report that doesn't change visibility doesn't fire", async () => {
  const views = new DesignCanvasViews();
  await views.report("chat-a", "ws-1", view("page-1"), 0, true);
  const { fired } = presenceLog(views);
  await views.report("chat-a", "ws-1", view("page-1", 40), 0, true);
  await views.showPage("chat-a", "ws-1", "page-2");
  // A stale report still says the canvas is open and shown.
  await views.report("chat-a", "ws-1", view("page-1", 80), 0, true);
  await views.report("chat-c", "ws-2", view("page-1"), 0, false);
  assert.deepEqual(fired, []);
});

test("a stale report still updates visibility, and forgetting a chat or removing a workspace drops its count", async () => {
  const views = new DesignCanvasViews();
  await views.report("chat-a", "ws-1", view("page-1"), 0, true);
  await views.showPage("chat-a", "ws-1", "page-2");
  const { fired } = presenceLog(views);
  await views.report("chat-a", "ws-1", view("page-1"), 0, false);
  assert.equal(views.visible("ws-1"), 0);
  await views.report("chat-a", "ws-1", view("page-2"), 1, true);
  await views.forget("chat-a", "ws-1");
  assert.deepEqual(fired, [
    ["ws-1", 0],
    ["ws-1", 1],
    ["ws-1", 0],
  ]);
});

test("a canvas counts only while its window is shown: minimizing or hiding the window drops it, restoring brings it back", async () => {
  const views = new DesignCanvasViews();
  const { fired } = presenceLog(views);
  const window = { minimized: false, visible: true };
  const shown = () => window.visible && !window.minimized;
  await views.report("chat-a", "ws-1", view("page-1"), 0, true, shown);
  assert.equal(views.visible("ws-1"), 1);
  window.minimized = true;
  views.windowChanged();
  assert.equal(views.visible("ws-1"), 0);
  window.minimized = false;
  views.windowChanged();
  assert.equal(views.visible("ws-1"), 1);
  window.visible = false;
  views.windowChanged();
  views.windowChanged();
  assert.deepEqual(
    fired,
    [
      ["ws-1", 1],
      ["ws-1", 0],
      ["ws-1", 1],
      ["ws-1", 0],
    ],
    "each change fires once",
  );
  // The pane must still be shown: a shown window never counts a hidden pane.
  window.visible = true;
  await views.report("chat-a", "ws-1", view("page-1"), 0, false, shown);
  assert.equal(views.visible("ws-1"), 0);
});

test("the presence listener can unsubscribe, and a throwing one never breaks a report", async () => {
  const views = new DesignCanvasViews({ onError: () => undefined });
  views.onPresence(() => {
    throw new Error("listener failed");
  });
  const { fired, stop } = presenceLog(views);
  await views.report("chat-a", "ws-1", view("page-1"), 0, true);
  stop();
  views.unmount("chat-a");
  assert.deepEqual(fired, [["ws-1", 1]]);
  assert.equal(views.mounted("ws-1"), 0);
});

test("shutdown waits for a held carry load and flushes its view change to disk", async (t) => {
  const root = await tempRoot(t);
  const canvasesRoot = path.join(root, "canvases");
  const viewsRoot = path.join(root, "views");

  const seedStore = new DesignCanvasStore({ root: () => canvasesRoot });
  await seedStore.update("from-ws", (doc) => ({
    ...doc,
    frames: [
      {
        id: "f1",
        kind: "note",
        title: "Note",
        text: "Draft",
        pageId: doc.pages[0]!.id,
        x: 0,
        y: 0,
        w: 240,
        h: 160,
        createdBy: "person",
      },
    ],
  }));

  let releaseLoad!: () => void;
  const loadGate = new Promise<void>((resolve) => {
    releaseLoad = resolve;
  });
  let loadCalls = 0;

  type TestDesignSubsystems = { designCanvas: { designCanvasViews: DesignCanvasViews } };
  const registry = createLoadedSubsystemRegistry<TestDesignSubsystems>();
  const loader = createDesignCanvasLoader({
    loadModule: async () => {
      loadCalls += 1;
      await loadGate;
      const store = new DesignCanvasStore({ root: () => canvasesRoot });
      // Long write delay: only shutdown's explicit flush can persist the view before exit.
      const views = new DesignCanvasViews({ root: () => viewsRoot, writeDelayMs: 60_000 });
      const carry = createDesignCanvasCarry({
        store,
        views,
        newId: (() => {
          let id = 0;
          return () => `carried-${++id}`;
        })(),
      });
      registry.register("designCanvas", { designCanvasViews: views });
      return { designCanvasViews: views, designCanvasCarry: carry };
    },
    peekRegistered: () => registry.peek("designCanvas"),
  });

  // An attach starts carrying the chat's canvas while the design subsystem load is still held open.
  const carryPromise = loader.run(({ designCanvasCarry }) =>
    designCanvasCarry.carry({
      chatId: "chat-1",
      label: "Scratch",
      fromWorkspaceId: "from-ws",
      toWorkspaceId: "to-ws",
      copied: [],
    }),
  );

  // Shutdown starts the design views flush while loadGate is held.
  assert.equal(loader.beginShutdown(), true);
  let shutdownDone = false;
  const shutdownPromise = loader.flushForShutdown({ drainBudgetMs: 1_000 }).then((flushed) => {
    shutdownDone = true;
    return flushed;
  });
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(
    shutdownDone,
    false,
    "shutdown must wait while the operation's design-canvas load is still held",
  );

  // Releasing the load lets carry finish its store update and showPage before shutdown's final flush completes.
  releaseLoad();
  assert.equal(await carryPromise, "carried");
  assert.equal(await shutdownPromise, true);
  assert.equal(loadCalls, 1);

  // A fresh DesignCanvasViews reading from disk sees the carried page and focusId.
  const persisted = new DesignCanvasViews({ root: () => viewsRoot });
  const kept = await persisted.kept("chat-1", "to-ws");
  assert.ok(kept, "carried view must be persisted on disk");
  assert.equal(kept.pageId, "carried-1");
  assert.equal(kept.focusId, 1);
});

test("a never-settling operation does not block flushing another workspace's pending views within budget", async (t) => {
  const root = await tempRoot(t);
  const viewsRoot = path.join(root, "views");
  const views = new DesignCanvasViews({ root: () => viewsRoot, writeDelayMs: 60_000 });

  type TestDesignSubsystems = { designCanvas: { designCanvasViews: DesignCanvasViews } };
  const registry = createLoadedSubsystemRegistry<TestDesignSubsystems>();
  const loader = createDesignCanvasLoader({
    loadModule: async () => {
      registry.register("designCanvas", { designCanvasViews: views });
      return { designCanvasViews: views };
    },
    peekRegistered: () => registry.peek("designCanvas"),
  });

  // Load the subsystem and dirty an unrelated workspace before shutdown.
  await loader.run(async ({ designCanvasViews }) => {
    await designCanvasViews.report("chat-1", "ws-clean", view("p-clean", 42), 0);
  });

  // Hold one tracked operation open forever, and also dirty a second workspace during drain.
  void loader.run(() => new Promise<void>(() => {}));
  assert.equal(loader.beginShutdown(), true);

  const lateDirty = views.report("chat-2", "ws-late", view("p-late", 7), 0);
  const outcome = await withDeadline(() => loader.flushForShutdown({ drainBudgetMs: 60 }), 500);
  await lateDirty;

  assert.equal(
    outcome.status,
    "fulfilled",
    "shutdown flush must settle within budget even with a hung operation",
  );
  assert.equal(outcome.value, true);

  const reloaded = new DesignCanvasViews({ root: () => viewsRoot });
  assert.deepEqual(await reloaded.kept("chat-1", "ws-clean"), {
    pageId: "p-clean",
    viewport: { x: 42, y: 0, zoom: 1 },
    focusId: 0,
    viewports: { "p-clean": { x: 42, y: 0, zoom: 1 } },
  });
  assert.deepEqual(await reloaded.kept("chat-2", "ws-late"), {
    pageId: "p-late",
    viewport: { x: 7, y: 0, zoom: 1 },
    focusId: 0,
    viewports: { "p-late": { x: 7, y: 0, zoom: 1 } },
  });
});

test("DesignCanvasViews.flush writes ready workspaces even when another workspace load hangs", async (t) => {
  const root = await tempRoot(t);
  const views = new DesignCanvasViews({
    root: () => root,
    writeDelayMs: 60_000,
    readFile: (file) => {
      if (path.basename(file) === "ws-hung.json") {
        return new Promise<string>(() => {});
      }
      return readFile(file, "utf8");
    },
  });

  await views.report("chat-clean", "ws-clean", view("p-ready", 15), 0);
  // Start a mutation on ws-hung whose initial readFile never resolves.
  void views.showPage("chat-hung", "ws-hung", "p-hung");

  const outcome = await withDeadline(() => views.flush({ drainBudgetMs: 40 }), 500);
  assert.equal(
    outcome.status,
    "fulfilled",
    "a hung workspace load must not block flushing other workspaces",
  );

  const reloaded = new DesignCanvasViews({ root: () => root });
  assert.deepEqual(await reloaded.kept("chat-clean", "ws-clean"), {
    pageId: "p-ready",
    viewport: { x: 15, y: 0, zoom: 1 },
    focusId: 0,
    viewports: { "p-ready": { x: 15, y: 0, zoom: 1 } },
  });
});

test("closing lazy IPC refuses new view invokes while shutdown waits for an active tracked designCanvas:view handler", async (t) => {
  const root = await tempRoot(t);
  const viewsRoot = path.join(root, "views");
  const views = new DesignCanvasViews({ root: () => viewsRoot, writeDelayMs: 60_000 });

  const timeline: string[] = [];
  const flushSpy = {
    flush: async (options?: { drainBudgetMs?: number }) => {
      if (options?.drainBudgetMs !== 0) {
        timeline.push("final-flush");
      }
      await views.flush(options);
    },
  };

  type TestDesignSubsystems = { designCanvas: { designCanvasViews: typeof flushSpy } };
  const registry = createLoadedSubsystemRegistry<TestDesignSubsystems>();
  const loader = createDesignCanvasLoader({
    loadModule: async () => ({ designCanvasViews: flushSpy }),
    peekRegistered: () => registry.peek("designCanvas"),
  });

  let enteredActiveView!: () => void;
  const reachedActiveView = new Promise<void>((resolve) => {
    enteredActiveView = resolve;
  });
  let releaseActiveView!: () => void;
  const activeViewGate = new Promise<void>((resolve) => {
    releaseActiveView = resolve;
  });

  const registered = new Map<string, IpcInvokeHandler>();
  const scope = createIpcCaptureScope<IpcInvokeHandler>();
  const registerHandle = (channel: string, listener: IpcInvokeHandler) => {
    scope.handle(channel, listener, (targetChannel, targetListener) => {
      registered.set(targetChannel, targetListener);
    });
  };

  const ipcGroup = createLazyIpcGroup(
    { handle: registerHandle, capture: (run) => scope.capture(run), beforeLoad: () => undefined },
    {
      name: "design-canvas",
      channels: ["designCanvas:view", "designCanvas:get"],
      policies: {
        "designCanvas:view": "main-window",
        "designCanvas:get": "main-window",
      },
    },
    async () => {
      registry.register("designCanvas", { designCanvasViews: flushSpy });
      return () => {
        // Exercises the real production channel-tracking wrapper used by design-canvas-main.ts.
        const trackedHandle = trackDesignCanvasViewHandlers(registerHandle, loader);
        trackedHandle("designCanvas:view", async (_event, mode, pageId) => {
          if (mode === "hold") {
            enteredActiveView();
            await activeViewGate;
          }
          await views.report("chat-ipc", "ws-ipc", view(String(pageId), 77), 0);
        });
        trackedHandle("designCanvas:get", () => "ok");
      };
    },
  );

  // First invoke loads the lazy IPC group cleanly.
  await registered.get("designCanvas:view")?.({}, "immediate", "p-initial");
  await views.flush();

  // Start a second invoke that is already admitted before shutdown closes IPC admission.
  const activeInvoke = Promise.resolve().then(() =>
    registered.get("designCanvas:view")?.({}, "hold", "p-active"),
  );
  await reachedActiveView;

  closeLazyIpcGroups([ipcGroup]);
  await assert.rejects(
    async () => await registered.get("designCanvas:view")?.({}, "immediate", "p-rejected"),
    /closed for shutdown/u,
  );

  assert.equal(loader.beginShutdown(), true);
  const shutdownPromise = loader.flushForShutdown({ drainBudgetMs: 1_000 });
  // Yield one macrotask turn so an untracked shutdown would have already reached its final flush.
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.deepEqual(
    [...timeline],
    [],
    "final flush must not run before the active tracked designCanvas:view handler settles",
  );

  timeline.push("released");
  releaseActiveView();
  await activeInvoke;
  assert.equal(await shutdownPromise, true);
  assert.deepEqual(timeline, ["released", "final-flush"]);

  const reloaded = new DesignCanvasViews({ root: () => viewsRoot });
  assert.deepEqual(await reloaded.kept("chat-ipc", "ws-ipc"), {
    pageId: "p-active",
    viewport: { x: 77, y: 0, zoom: 1 },
    focusId: 0,
    viewports: {
      "p-initial": { x: 77, y: 0, zoom: 1 },
      "p-active": { x: 77, y: 0, zoom: 1 },
    },
  });
});

test("shutdown waits for held forgetChat and removeWorkspace loads before flushing views", async (t) => {
  const root = await tempRoot(t);
  const canvasesRoot = path.join(root, "canvases");
  const viewsRoot = path.join(root, "views");

  const seedViews = new DesignCanvasViews({ root: () => viewsRoot });
  await seedViews.report("chat-a", "ws-1", view("p1", 10), 0);
  await seedViews.report("chat-b", "ws-1", view("p2", 20), 0);
  await seedViews.report("chat-c", "ws-2", view("p1", 30), 0);
  await seedViews.flush();

  let releaseLoad!: () => void;
  const loadGate = new Promise<void>((resolve) => {
    releaseLoad = resolve;
  });

  const loader = createDesignCanvasLoader({
    loadModule: async () => {
      await loadGate;
      const store = new DesignCanvasStore({ root: () => canvasesRoot });
      const views = new DesignCanvasViews({ root: () => viewsRoot, writeDelayMs: 60_000 });
      return {
        designCanvasViews: views,
        designCanvasChatCleanup: createDesignChatCleanup({ store, views }),
        designCanvasWorkspaceCleanup: createDesignWorkspaceCleanup({ store, views }),
      };
    },
  });

  const forgetPromise = loader.run(({ designCanvasChatCleanup }) =>
    designCanvasChatCleanup.forgetChat("chat-a", "ws-1", "all"),
  );
  const removePromise = loader.run(({ designCanvasWorkspaceCleanup }) =>
    designCanvasWorkspaceCleanup.removeWorkspace("ws-2"),
  );

  assert.equal(loader.beginShutdown(), true);
  let shutdownDone = false;
  const shutdownPromise = loader.flushForShutdown().then((flushed) => {
    shutdownDone = true;
    return flushed;
  });
  await Promise.resolve();
  assert.equal(shutdownDone, false);

  releaseLoad();
  await Promise.all([forgetPromise, removePromise]);
  assert.equal(await shutdownPromise, true);

  const ws1Stored = JSON.parse(await readFile(path.join(viewsRoot, "ws-1.json"), "utf8")) as Record<
    string,
    unknown
  >;
  assert.deepEqual(Object.keys(ws1Stored), ["chat-b"]);
  await assert.rejects(stat(path.join(viewsRoot, "ws-2.json")), { code: "ENOENT" });
});

test("shutdown skips untouched design-canvas loader without importing it", async () => {
  let loadCalls = 0;
  const loader = createDesignCanvasLoader({
    loadModule: async () => {
      loadCalls += 1;
      return { designCanvasViews: new DesignCanvasViews() };
    },
  });

  assert.equal(loader.hasPendingOrLoaded(), false);
  assert.equal(loader.beginShutdown(), false);
  assert.equal(await loader.flushForShutdown(), false);
  assert.equal(loadCalls, 0);
});

test("an admitted tracked operation that never reaches Design does not import the module on shutdown", async () => {
  let loadCalls = 0;
  const loader = createDesignCanvasLoader({
    loadModule: async () => {
      loadCalls += 1;
      return { designCanvasViews: new DesignCanvasViews() };
    },
  });

  let releaseOp!: () => void;
  const opGate = new Promise<void>((resolve) => {
    releaseOp = resolve;
  });

  const op = loader.track(() => opGate);
  assert.equal(loader.beginShutdown(), true);
  let shutdownDone = false;
  const shutdown = loader.flushForShutdown({ drainBudgetMs: 1_000 }).then((flushed) => {
    shutdownDone = true;
    return flushed;
  });
  await Promise.resolve();
  assert.equal(shutdownDone, false);

  releaseOp();
  await op;
  assert.equal(await shutdown, false);
  assert.equal(loadCalls, 0);
});

test("DesignCanvasViews.flush waits for an in-flight showPage awaiting initial workspace load", async (t) => {
  const root = await tempRoot(t);
  const views = new DesignCanvasViews({ root: () => root, writeDelayMs: 60_000 });

  // Start showPage and flush concurrently without awaiting showPage first.
  const shown = views.showPage("chat-1", "ws-1", "p-target");
  const flushed = views.flush();
  await Promise.all([shown, flushed]);

  const reloaded = new DesignCanvasViews({ root: () => root });
  const kept = await reloaded.kept("chat-1", "ws-1");
  assert.ok(kept);
  assert.equal(kept.pageId, "p-target");
  assert.equal(kept.focusId, 1);
});

test("operations that outlive the drain budget still persist view changes via shutdown self-flush, even when rejecting", async (t) => {
  const root = await tempRoot(t);
  const viewsRoot = path.join(root, "views");
  const views = new DesignCanvasViews({ root: () => viewsRoot, writeDelayMs: 60_000 });

  type TestDesignSubsystems = { designCanvas: { designCanvasViews: DesignCanvasViews } };
  const registry = createLoadedSubsystemRegistry<TestDesignSubsystems>();
  const loader = createDesignCanvasLoader({
    loadModule: async () => {
      registry.register("designCanvas", { designCanvasViews: views });
      return { designCanvasViews: views };
    },
    peekRegistered: () => registry.peek("designCanvas"),
  });

  // Load the subsystem during normal operation.
  await loader.run(async () => undefined);

  let releaseOk!: () => void;
  const okGate = new Promise<void>((resolve) => {
    releaseOk = resolve;
  });
  let releaseErr!: () => void;
  const errGate = new Promise<void>((resolve) => {
    releaseErr = resolve;
  });

  const lateOk = loader.track(async () => {
    await okGate;
    await views.showPage("chat-ok", "ws-ok", "p-late-ok");
  });
  const lateReject = loader.run(async ({ designCanvasViews }) => {
    await errGate;
    await designCanvasViews.showPage("chat-err", "ws-err", "p-late-err");
    throw new Error("post-view step failed");
  });

  // Shutdown hits its 30 ms drain cap and completes its final flush before either op finishes.
  assert.equal(loader.beginShutdown(), true);
  assert.equal(await loader.flushForShutdown({ drainBudgetMs: 30 }), true);

  // First release the late tracked op and verify it self-flushes on its own before lateReject runs.
  releaseOk();
  await lateOk;
  const afterOk = new DesignCanvasViews({ root: () => viewsRoot });
  const okKept = await afterOk.kept("chat-ok", "ws-ok");
  assert.ok(okKept, "late resolving tracked operation must self-flush to disk");
  assert.equal(okKept.pageId, "p-late-ok");
  assert.equal(okKept.focusId, 1);

  // Then release the late rejecting op and verify its prior view change still self-flushes.
  releaseErr();
  await assert.rejects(lateReject, /post-view step failed/u);
  const afterErr = new DesignCanvasViews({ root: () => viewsRoot });
  const errKept = await afterErr.kept("chat-err", "ws-err");
  assert.ok(errKept, "late rejecting operation must still self-flush its prior view change");
  assert.equal(errKept.pageId, "p-late-err");
  assert.equal(errKept.focusId, 1);
});

test("shutdown self-flush logs flush errors without masking the operation's own rejection", async () => {
  const flushErrors: unknown[] = [];
  const loader = createDesignCanvasLoader({
    loadModule: async () => ({
      designCanvasViews: {
        flush: async () => {
          throw new Error("disk write failed");
        },
      },
    }),
    onFlushError: (error) => flushErrors.push(error),
  });

  await loader.run(async () => undefined);
  loader.beginShutdown();

  await assert.rejects(
    loader.run(async () => {
      throw new Error("original operation error");
    }),
    /original operation error/u,
  );
  assert.equal(flushErrors.length, 1);
  assert.match(String(flushErrors[0]), /disk write failed/u);
});

test("flushForShutdown writes already-dirty views before waiting on the drain budget", async (t) => {
  const root = await tempRoot(t);
  const viewsRoot = path.join(root, "views");

  let wroteBeforeDrain!: () => void;
  const wrotePromise = new Promise<void>((resolve) => {
    wroteBeforeDrain = resolve;
  });

  const views = new DesignCanvasViews({
    root: () => viewsRoot,
    writeDelayMs: 60_000,
    writeJson: async (file, value) => {
      await mkdir(path.dirname(file), { recursive: true });
      await writeFile(file, JSON.stringify(value), "utf8");
      if (path.basename(file) === "ws-before.json") wroteBeforeDrain();
    },
  });

  type TestDesignSubsystems = { designCanvas: { designCanvasViews: DesignCanvasViews } };
  const registry = createLoadedSubsystemRegistry<TestDesignSubsystems>();
  const loader = createDesignCanvasLoader({
    loadModule: async () => {
      registry.register("designCanvas", { designCanvasViews: views });
      return { designCanvasViews: views };
    },
    peekRegistered: () => registry.peek("designCanvas"),
  });

  await loader.run(async ({ designCanvasViews }) => {
    await designCanvasViews.report("chat-1", "ws-before", view("p-before", 12), 0);
  });

  // Start a held operation and start shutdown with a very long drain budget (60 s).
  let releaseHeld!: () => void;
  const heldGate = new Promise<void>((resolve) => {
    releaseHeld = resolve;
  });
  const heldOp = loader.track(() => heldGate);
  loader.beginShutdown();
  const shutdownPromise = loader.flushForShutdown({ drainBudgetMs: 60_000 });
  t.after(async () => {
    releaseHeld();
    await Promise.allSettled([heldOp, shutdownPromise]);
  });

  // The already-dirty workspace must hit disk immediately in Phase 1, long before the 60 s drain cap.
  const outcome = await withDeadline(() => wrotePromise, 10_000);
  assert.equal(
    outcome.status,
    "fulfilled",
    "Phase 1 must flush already-dirty views before waiting on drain",
  );

  const reloaded = new DesignCanvasViews({ root: () => viewsRoot });
  assert.deepEqual(await reloaded.kept("chat-1", "ws-before"), {
    pageId: "p-before",
    viewport: { x: 12, y: 0, zoom: 1 },
    focusId: 0,
    viewports: { "p-before": { x: 12, y: 0, zoom: 1 } },
  });
});

test("trackDesignCanvasViewHandlers drains every v2 view/canvas-mutating channel before shutdown flush and skips read-only channels", async (t) => {
  const root = await tempRoot(t);
  const viewsRoot = path.join(root, "views");

  const mutatingChannels = [
    "designCanvas:view",
    "designCanvas:save",
    "designCanvas:placeArtifact",
    "designCanvas:placeAppRoute",
    "designCanvas:placeComponents",
    "designCanvas:placeStyles",
    "designCanvas:addAppView",
    "designCanvas:appPageVariant",
    "designCanvas:appPageTrash",
    "designCanvas:appAdopt",
    "designApp:scaffold",
  ];
  const readOnlyChannels = [
    "designCanvas:get",
    "designCanvas:appRoutes",
    "designCanvas:appAdoptPlan",
    "designApp:status:get",
  ];

  for (const channel of mutatingChannels) {
    const timeline: string[] = [];
    const views = new DesignCanvasViews({ root: () => viewsRoot });
    const flushSpy = {
      flush: async (options?: { drainBudgetMs?: number }) => {
        if (options?.drainBudgetMs !== 0) timeline.push("final-flush");
        await views.flush(options);
      },
    };
    const loader = createDesignCanvasLoader({
      loadModule: async () => ({ designCanvasViews: flushSpy }),
      peekRegistered: () => ({ designCanvasViews: flushSpy }),
    });

    const registered = new Map<string, IpcInvokeHandler>();
    const trackedHandle = trackDesignCanvasViewHandlers((name, listener) => {
      registered.set(name, listener);
    }, loader);

    let entered!: () => void;
    const reached = new Promise<void>((resolve) => {
      entered = resolve;
    });
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });

    const safeId = channel.replace(/:/g, "-");
    trackedHandle(channel, async () => {
      entered();
      await gate;
      await views.showPage(`chat-${safeId}`, `ws-${safeId}`, `page-${safeId}`);
    });

    const inFlight = Promise.resolve().then(() => registered.get(channel)?.({}));
    await reached;

    assert.equal(
      loader.beginShutdown(),
      true,
      `${channel} must be tracked as active before shutdown`,
    );
    const shutdownPromise = loader.flushForShutdown({ drainBudgetMs: 1_000 });
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.deepEqual(
      [...timeline],
      [],
      `final flush must wait for active ${channel} handler to settle`,
    );

    timeline.push("released");
    release();
    await inFlight;
    assert.equal(await shutdownPromise, true);
    assert.deepEqual(
      timeline,
      ["released", "final-flush"],
      `${channel} must settle before final flush`,
    );
  }

  // Read-only channels must not block shutdown drain.
  const readTimeline: string[] = [];
  const readViews = new DesignCanvasViews({ root: () => viewsRoot });
  const readFlushSpy = {
    flush: async (options?: { drainBudgetMs?: number }) => {
      if (options?.drainBudgetMs !== 0) readTimeline.push("final-flush");
      await readViews.flush(options);
    },
  };
  const readLoader = createDesignCanvasLoader({
    loadModule: async () => ({ designCanvasViews: readFlushSpy }),
    peekRegistered: () => ({ designCanvasViews: readFlushSpy }),
  });
  const readRegistered = new Map<string, IpcInvokeHandler>();
  const readTracked = trackDesignCanvasViewHandlers((name, listener) => {
    readRegistered.set(name, listener);
  }, readLoader);
  const releases: Array<() => void> = [];
  for (const channel of readOnlyChannels) {
    readTracked(
      channel,
      () =>
        new Promise<void>((resolve) => {
          releases.push(resolve);
        }),
    );
    void readRegistered.get(channel)?.({});
  }
  t.after(() => {
    for (const release of releases) release();
  });
  assert.equal(await readLoader.flushForShutdown({ drainBudgetMs: 1_000 }), true);
  assert.deepEqual(readTimeline, ["final-flush"]);
});

test("designTurnPages with preferKeptView places scaffolded content on the chat's current page when view switches during consent", async (t) => {
  const root = await tempRoot(t);
  const views = new DesignCanvasViews({ root: () => path.join(root, "views") });
  const doc = {
    pages: [
      { id: "p1", name: "Page 1", frames: [], notes: [], groups: [], connectors: [], comments: [] },
      { id: "p2", name: "Page 2", frames: [], notes: [], groups: [], connectors: [], comments: [] },
    ],
    chatPages: { "chat-1": "p1" },
  };

  // Person starts scaffold while on p1.
  await views.report("chat-1", "ws-1", view("p1", 0), 0);
  const pages = designTurnPages({
    views,
    chatId: "chat-1",
    message: { selection: [], pageId: "p1" },
    preferKeptView: true,
  });

  // While the scaffold consent card is open, the person switches to p2.
  await views.report("chat-1", "ws-1", view("p2", 40), 0);

  // At commit time, preferKeptView resolves p2 (the authoritative current page) rather than stale p1.
  const resolved = await pages.view(doc, "ws-1");
  assert.equal(resolved.pageId, "p2");
  assert.equal(resolved.viewport.x, 40);
});

test("reports that only change visibility or pane size do not rewrite the views file", async (t) => {
  const root = await tempRoot(t);
  let writes = 0;
  const views = new DesignCanvasViews({
    root: () => root,
    writeDelayMs: 0,
    writeJson: async () => {
      writes += 1;
    },
  });
  await views.report("chat-a", "ws-1", { ...view("p1", 10), size: { w: 800, h: 600 } }, 0, true);
  await views.flush();
  assert.equal(writes, 1);

  // Only visibility and container size change; persisted fields stay identical.
  await views.report("chat-a", "ws-1", { ...view("p1", 10), size: { w: 1024, h: 768 } }, 0, false);
  await views.flush();
  assert.equal(writes, 1, "memory-only view changes must not schedule a disk write");

  // Moving the viewport dirties persisted state and writes once.
  await views.report("chat-a", "ws-1", { ...view("p1", 40), size: { w: 1024, h: 768 } }, 0, true);
  await views.flush();
  assert.equal(writes, 2);
});
