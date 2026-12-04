// Installs happy-dom and the fake IPC bridge; must stay the first import.
import {
  emitBotTestNotification,
  installBotTestIpc,
  type BotTestIpcCall,
} from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, beforeEach, mock, test } from "node:test";
import { act, cleanup, render } from "@testing-library/react";
import { deletePage, renamePage } from "../shared/design-canvas/pages";
import {
  appRouteKey,
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../shared/design-canvas/schema";
import {
  createInitialDesignCanvasSyncState,
  DESIGN_CANVAS_CLOSED_RETRY_MS,
  DESIGN_CANVAS_SAVE_DELAY_MS,
  isDesignCanvasFlushComplete,
  reduceDesignCanvasSync,
  resetClosedRefusedCanvasesForTests,
  selectDesignCanvasGuard,
  selectDesignCanvasView,
  useDesignCanvas,
} from "./use-design-canvas";
import { discardRefusedDesignCanvas, hasRefusedDesignCanvas } from "./design-refused-store";
import { applyNodeChanges, gestureEdit } from "./canvas-adapter-core";

type Controller = ReturnType<typeof useDesignCanvas>;
type SaveReply =
  | {
      ok: true;
      revision: number;
      chatPages?: Record<string, string>;
      namedFor?: Record<string, string>;
    }
  | { ok: false; reason: "conflict"; doc: DesignCanvas }
  | { ok: false; reason: "moved"; workspaceId: string }
  | { ok: false; reason: "invalid"; issues: string[] };

function note(id: string, x = 0): DesignFrame {
  return {
    id,
    kind: "note",
    title: id,
    x,
    y: 0,
    w: 200,
    h: 120,
    text: id,
    pageId: "page-1",
    createdBy: "person",
  };
}
function canvas(revision: number, ...frames: DesignFrame[]): DesignCanvas {
  return { ...emptyDesignCanvas(), revision, frames };
}
const moveTo =
  (id: string, x: number) =>
  (doc: DesignCanvas): DesignCanvas => ({
    ...doc,
    frames: doc.frames.map((frame) => (frame.id === id ? { ...frame, x } : frame)),
  });
const addNote =
  (id: string) =>
  (doc: DesignCanvas): DesignCanvas => ({ ...doc, frames: [...doc.frames, note(id)] });
const xOf = (doc: DesignCanvas | undefined, id: string) =>
  doc?.frames.find((frame) => frame.id === id)?.x;
const ids = (doc: DesignCanvas | undefined) => doc?.frames.map((frame) => frame.id) ?? [];

let calls: BotTestIpcCall[];
let stored: DesignCanvas;
let saveReplies: Array<(doc: DesignCanvas, base: number) => SaveReply | Promise<SaveReply>>;
let controller: Controller;
let movedTo: string[];

function Probe({ chatId, workspaceId = "workspace-1" }: { chatId: string; workspaceId?: string }) {
  controller = useDesignCanvas(workspaceId, chatId, { onMoved: (id) => movedTo.push(id) });
  return null;
}

const saves = () => calls.filter((call) => call.channel === "designCanvas:save");
const gets = () => calls.filter((call) => call.channel === "designCanvas:get");
/** Lets pending IPC promises and the React updates they cause settle. */
async function settle() {
  for (let index = 0; index < 5; index += 1) await act(async () => {});
}
async function tick(ms: number) {
  await act(async () => {
    mock.timers.tick(ms);
  });
  await settle();
}
async function mount(chatId = "chat-1") {
  const view = render(<Probe chatId={chatId} />);
  await settle();
  return view;
}

beforeEach(() => {
  mock.timers.enable({ apis: ["setTimeout"] });
  stored = canvas(4, note("a"));
  saveReplies = [];
  movedTo = [];
  calls = installBotTestIpc({
    "designCanvas:get": () => structuredClone(stored),
    "designCanvas:save": (_chatId, doc, base) => {
      const reply = saveReplies.shift();
      if (reply) return reply(doc as DesignCanvas, base as number);
      stored = { ...(doc as DesignCanvas), revision: (base as number) + 1 };
      return { ok: true, revision: stored.revision };
    },
  });
});

afterEach(() => {
  cleanup();
  resetClosedRefusedCanvasesForTests();
  mock.timers.reset();
});

test("the canvas loads, then two quick edits make one save from the loaded revision", async () => {
  await mount();
  assert.equal(controller.status, "ready");
  assert.deepEqual(ids(controller.doc), ["a"]);

  await act(async () => controller.change(moveTo("a", 50)));
  await tick(400);
  await act(async () => controller.change(addNote("b")));
  assert.equal(xOf(controller.doc, "a"), 50, "edits show at once");
  await tick(799);
  assert.equal(saves().length, 0, "still inside the 800 ms debounce");
  await tick(1);

  assert.equal(saves().length, 1);
  const [chatId, doc, base, options] = saves()[0]!.args as [
    string,
    DesignCanvas,
    number,
    { workspaceId?: string },
  ];
  assert.equal(chatId, "chat-1");
  assert.equal(base, 4);
  assert.equal(
    options.workspaceId,
    "workspace-1",
    "the save names the workspace whose canvas this is",
  );
  assert.deepEqual(ids(doc), ["a", "b"]);
  assert.equal(xOf(doc, "a"), 50);
  assert.equal(controller.status, "ready");
});

test("a conflicting save takes the other window's canvas and reapplies this edit on top", async () => {
  await mount();
  // Another window added "c" and saved revision 5 first.
  const theirs = canvas(5, note("a"), note("c", 900));
  saveReplies.push(() => ({ ok: false, reason: "conflict", doc: theirs }));

  await act(async () => controller.change(moveTo("a", 300)));
  await tick(800);

  assert.equal(saves().length, 2, "the edit is saved again straight after the conflict");
  const [, retried, base] = saves()[1]!.args as [string, DesignCanvas, number];
  assert.equal(base, 5);
  assert.deepEqual(ids(retried), ["a", "c"], "their frame is kept");
  assert.equal(xOf(retried, "a"), 300, "and so is this window's move");
  assert.deepEqual(ids(controller.doc), ["a", "c"]);
  assert.equal(xOf(controller.doc, "a"), 300);
  assert.equal(controller.status, "ready");
});

test("an edit that conflicts twice is not retried forever", async () => {
  await mount();
  saveReplies.push(
    () => ({ ok: false, reason: "conflict", doc: canvas(5, note("a"), note("c")) }),
    () => ({ ok: false, reason: "conflict", doc: canvas(6, note("a"), note("c"), note("d")) }),
  );
  await act(async () => controller.change(moveTo("a", 300)));
  await tick(800);
  await tick(5000);
  assert.equal(saves().length, 2);
  assert.equal(controller.status, "error");
  assert.deepEqual(ids(controller.doc), ["a", "c", "d"], "the latest stored canvas is shown");
  assert.equal(xOf(controller.doc, "a"), 300, "with this window's edit still on top");

  // The next edit saves both, on the newest stored revision.
  await act(async () => controller.change(addNote("b")));
  await tick(800);
  assert.equal(saves().length, 3);
  const [, doc, base] = saves()[2]!.args as [string, DesignCanvas, number];
  assert.equal(base, 6);
  assert.deepEqual(ids(doc), ["a", "c", "d", "b"]);
  assert.equal(xOf(doc, "a"), 300, "the edit that conflicted twice is not lost");
  assert.equal(controller.status, "ready");
});

test("an update from elsewhere reloads an idle canvas but waits while an edit is pending", async () => {
  await mount();
  assert.equal(gets().length, 1);

  stored = canvas(5, note("a"), note("remote"));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 5,
    }),
  );
  await settle();
  assert.equal(gets().length, 2);
  assert.deepEqual(ids(controller.doc), ["a", "remote"]);

  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-2",
      chatId: "chat-1",
      revision: 9,
    }),
  );
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 5,
    }),
  );
  await settle();
  assert.equal(
    gets().length,
    2,
    "another workspace's update and an already-held revision are ignored",
  );

  // Another chat of the same workspace changed the shared canvas.
  stored = canvas(6, note("a"), note("remote"), note("from-b"));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-b",
      revision: 6,
    }),
  );
  await settle();
  assert.equal(gets().length, 3);
  assert.deepEqual(ids(controller.doc), ["a", "remote", "from-b"]);

  await act(async () => controller.change(moveTo("a", 70)));
  stored = canvas(7, note("a"), note("remote"), note("from-b"), note("later"));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 7,
    }),
  );
  await settle();
  assert.equal(gets().length, 3, "a pending edit is not thrown away by a reload");
  assert.equal(xOf(controller.doc, "a"), 70);

  saveReplies.push(() => ({ ok: false, reason: "conflict", doc: structuredClone(stored) }));
  await tick(800);
  assert.deepEqual(ids(controller.doc), ["a", "remote", "from-b", "later"]);
  assert.equal(xOf(controller.doc, "a"), 70);
});

test("leaving the canvas saves a pending edit at once", async () => {
  const view = await mount();
  await act(async () => controller.change(addNote("b")));
  assert.equal(saves().length, 0);
  view.unmount();
  await settle();
  assert.equal(saves().length, 1, "saved without waiting for the debounce");
  assert.deepEqual(ids(saves()[0]!.args[1] as DesignCanvas), ["a", "b"]);
});

test("an edit that cannot be saved as the canvas closes keeps trying, and is saved once the app can", async () => {
  const view = await mount();
  saveReplies.push(() => {
    throw new Error("store busy");
  });
  await act(async () => controller.change(addNote("b")));
  view.unmount();
  await settle();
  assert.equal(saves().length, 1, "leaving tried at once");
  assert.deepEqual(ids(stored), ["a"]);

  await tick(DESIGN_CANVAS_CLOSED_RETRY_MS[0]!);
  assert.equal(saves().length, 2, "and again after the canvas closed");
  assert.deepEqual(ids(stored), ["a", "b"], "the edit reached the store");
  await tick(60_000);
  assert.equal(saves().length, 2, "nothing more once it is saved");
});

test("a closed canvas stops retrying on its own after a few tries", async () => {
  const view = await mount();
  for (let index = 0; index < 20; index += 1) {
    saveReplies.push(() => {
      throw new Error("chat is gone");
    });
  }
  await act(async () => controller.change(addNote("b")));
  view.unmount();
  await settle();
  for (const delay of DESIGN_CANVAS_CLOSED_RETRY_MS) await tick(delay);
  const tries = saves().length;
  assert.equal(tries, DESIGN_CANVAS_CLOSED_RETRY_MS.length + 1);
  await tick(120_000);
  assert.equal(saves().length, tries, "no retry loop");
  // The edit is still held for the next quit, close or reload; let it save so no session outlives the test.
  saveReplies.length = 0;
  await act(async () => {
    await window.__aidenFlushPendingSaves?.();
  });
  assert.deepEqual(ids(stored), ["a", "b"]);
});

test("unsaved canvas edits keep the app's close guard dirty until they are saved, even after the canvas closes", async () => {
  const dataset = document.documentElement.dataset;
  const designDirty = () => (dataset.aidenDirtySources ?? "").split(" ").includes("design");
  const view = await mount();
  for (let index = 0; index < 20; index += 1) {
    saveReplies.push(() => {
      throw new Error("store busy");
    });
  }
  await act(async () => controller.change(addNote("b")));
  assert.equal(designDirty(), true, "an edit waiting to save is unsaved work");
  view.unmount();
  await settle();
  for (const delay of DESIGN_CANVAS_CLOSED_RETRY_MS) await tick(delay);
  assert.equal(designDirty(), true, "still unsaved after the closed canvas stopped retrying");
  assert.equal(dataset.aidenDirty, "1");

  // Quitting tries once more; the save fails again, so the guard stays dirty and main asks.
  await act(async () => {
    await window.__aidenFlushPendingSaves?.();
  });
  assert.equal(designDirty(), true, "a failed teardown flush leaves the work guarded");

  // A later flush that saves releases it.
  saveReplies.length = 0;
  await act(async () => {
    await window.__aidenFlushPendingSaves?.();
  });
  assert.deepEqual(ids(stored), ["a", "b"]);
  assert.equal(designDirty(), false);
  assert.equal(dataset.aidenDirty, "0");
});

test("quitting while a closed canvas still holds unsaved edits saves them", async () => {
  const view = await mount();
  saveReplies.push(() => {
    throw new Error("store busy");
  });
  await act(async () => controller.change(addNote("b")));
  view.unmount();
  await settle();
  assert.deepEqual(ids(stored), ["a"]);
  await act(async () => {
    await window.__aidenFlushPendingSaves?.();
  });
  assert.deepEqual(ids(stored), ["a", "b"], "the app's own flush before quitting saved it");
});

test("undo and redo step through recorded edits, and unrecorded edits fold into the last one", async () => {
  await mount();
  assert.equal(controller.canUndo, false);
  await act(async () => controller.change(moveTo("a", 10)));
  await act(async () => controller.change(moveTo("a", 20), { record: false }));
  await act(async () => controller.change(moveTo("a", 30), { record: false }));
  await act(async () => controller.change(addNote("b")));
  assert.equal(controller.canUndo, true);

  await act(async () => controller.undo());
  assert.deepEqual(ids(controller.doc), ["a"]);
  assert.equal(xOf(controller.doc, "a"), 30);
  await act(async () => controller.undo());
  assert.equal(xOf(controller.doc, "a"), 0, "the drag undoes as one step");
  assert.equal(controller.canUndo, false);
  assert.equal(controller.canRedo, true);

  await act(async () => controller.redo());
  assert.equal(xOf(controller.doc, "a"), 30);
  await tick(800);
  assert.equal(saves().length, 1, "undo and redo are saved like any edit");
  assert.equal(xOf(saves()[0]!.args[1] as DesignCanvas, "a"), 30);
});

test("3b: a save says which app routes an undo took off, ignoring static file frames", async () => {
  await mount();
  const app: DesignFrame = {
    id: "r",
    kind: "app",
    title: "/pricing",
    appRoot: ".",
    route: "/pricing",
    viewport: { width: 1280, height: 800 },
    scale: 0.5,
    x: 0,
    y: 400,
    w: 640,
    h: 436,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const page: DesignFrame = {
    id: "p",
    kind: "file",
    title: "q.html",
    path: "design/q.html",
    x: 700,
    y: 400,
    w: 640,
    h: 436,
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const optionsOf = (index: number) =>
    saves()[index]!.args[3] as { undone?: string[]; undoneRoutes?: string[] } | undefined;
  await act(async () =>
    controller.change((doc) => ({ ...doc, frames: [...doc.frames, page, app] })),
  );
  await tick(800);
  assert.equal(optionsOf(0)?.undoneRoutes, undefined);

  await act(async () => controller.undo());
  await tick(800);
  assert.equal(optionsOf(1)?.undone, undefined, "retired HTML undone option is not sent");
  assert.deepEqual(
    optionsOf(1)?.undoneRoutes,
    [appRouteKey(".", "/pricing")],
    "the undo took the route off",
  );

  await act(async () => controller.redo());
  await act(async () =>
    controller.change((doc) => ({
      ...doc,
      frames: doc.frames.filter((frame) => frame.id !== "r"),
    })),
  );
  await tick(800);
  assert.equal(
    optionsOf(2)?.undoneRoutes,
    undefined,
    "removing the frame by hand is the person's removal",
  );
});

test("an undo waiting to save does not take back a frame another window added", async () => {
  await mount();
  await act(async () => controller.change(addNote("b")));
  await act(async () => controller.undo());
  assert.deepEqual(ids(controller.doc), ["a"]);
  // Another window added "c" before this window's edits were saved.
  saveReplies.push(() => ({
    ok: false,
    reason: "conflict",
    doc: canvas(5, note("a"), note("c", 900)),
  }));
  await tick(800);

  const [, retried] = saves()[1]!.args as [string, DesignCanvas, number];
  assert.deepEqual(
    ids(retried),
    ["a", "c"],
    "their frame is saved, and the undone note stays gone",
  );
  assert.deepEqual(ids(controller.doc), ["a", "c"]);
});

test("after taking in another window's canvas, undo still takes back this window's edit but not what that window added", async () => {
  await mount();
  await act(async () => controller.change(moveTo("a", 10)));
  saveReplies.push(() => ({
    ok: false,
    reason: "conflict",
    doc: canvas(5, note("a"), note("c", 900)),
  }));
  await tick(800);
  assert.deepEqual(ids(controller.doc), ["a", "c"]);
  assert.equal(controller.canUndo, true, "taking in their canvas keeps this window's history");

  await act(async () => controller.undo());
  assert.deepEqual(ids(controller.doc), ["a", "c"]);
  assert.equal(xOf(controller.doc, "a"), 0);
  await tick(800);
  assert.deepEqual(ids(stored), ["a", "c"]);
  assert.equal(xOf(stored, "a"), 0);
});

/** Aiden saves `doc` in reply `turn` and an idle canvas hears about it. */
async function aidenSaves(doc: DesignCanvas, turn: string) {
  stored = doc;
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: doc.revision,
      aidenTurn: turn,
    }),
  );
  await settle();
}

test("all of one Aiden reply's canvas changes undo as one step, after which the person's own edits still undo", async () => {
  await mount();
  await act(async () => controller.change(moveTo("a", 10)));
  await tick(800);
  assert.equal(stored.revision, 5);

  await aidenSaves(canvas(6, note("a", 10), note("b", 400)), "reply-1");
  await aidenSaves(canvas(7, note("a", 10), note("b", 400), note("c", 800)), "reply-1");
  assert.deepEqual(ids(controller.doc), ["a", "b", "c"]);

  await act(async () => controller.undo());
  assert.deepEqual(ids(controller.doc), ["a"], "both of the reply's frames go in one undo");
  assert.equal(xOf(controller.doc, "a"), 10);
  await act(async () => controller.undo());
  assert.equal(xOf(controller.doc, "a"), 0, "the person's move before the reply is still undoable");

  await act(async () => controller.redo());
  await act(async () => controller.redo());
  assert.deepEqual(ids(controller.doc), ["a", "b", "c"]);
  await tick(800);
  assert.deepEqual(ids(stored), ["a", "b", "c"]);
});

test("undoing a turn that used a page keeps the picker on the stored claim", async () => {
  stored = {
    ...canvas(4, note("a")),
    pages: [
      { id: "page-1", name: "Page 1" },
      { id: "p2", name: "Pricing" },
    ],
  };
  await mount();
  await act(async () => controller.change(moveTo("a", 10)));
  await tick(800);
  // Aiden's reply makes Pricing this chat's page and adds a note there.
  await aidenSaves(
    {
      ...stored,
      revision: 6,
      chatPages: { "chat-1": "p2" },
      frames: [note("a", 10), { ...note("b"), pageId: "p2" }],
    },
    "reply-1",
  );
  assert.deepEqual(controller.doc?.chatPages, { "chat-1": "p2" });

  // Undoing the reply sends the old claims; the store keeps its own and says so.
  saveReplies.push((doc, base) => {
    stored = { ...doc, revision: base + 1, chatPages: { "chat-1": "p2" } };
    return { ok: true, revision: stored.revision, chatPages: { "chat-1": "p2" }, namedFor: {} };
  });
  await act(async () => controller.undo());
  await tick(800);
  assert.deepEqual(ids(controller.doc), ["a"]);
  assert.deepEqual(
    controller.doc?.chatPages,
    { "chat-1": "p2" },
    "the canvas shows the stored claim",
  );

  // The claim is in every kept step, so the next undo does not bring the stale one back.
  await act(async () => controller.undo());
  assert.equal(xOf(controller.doc, "a"), 0);
  assert.deepEqual(controller.doc?.chatPages, { "chat-1": "p2" });
  await tick(800);
  assert.deepEqual(stored.chatPages, { "chat-1": "p2" });
});

/** A save reply that answers only once `release` is called, as a save still on its way. */
function heldReply(answer: (doc: DesignCanvas, base: number) => SaveReply) {
  let release!: () => void;
  const gate = new Promise<void>((resolve) => (release = resolve));
  saveReplies.push(async (doc, base) => {
    await gate;
    return answer(doc, base);
  });
  return () => act(async () => release());
}

test("a save's stored claims do not undo a second undo made while that save was on its way", async () => {
  stored = {
    ...canvas(4, note("a")),
    pages: [
      { id: "page-1", name: "Page 1" },
      { id: "p", name: "P" },
      { id: "pa", name: "Pa" },
    ],
    chatPages: { "chat-1": "pa", "chat-b": "p" },
  };
  await mount();
  // The person deletes P, chat-b's page; chat-b moves to Page 1.
  await act(async () => controller.change((doc) => deletePage(doc, "p")));
  await tick(800);
  // This chat's reply makes Page 1 its page.
  await aidenSaves(
    { ...stored, revision: 6, chatPages: { "chat-1": "page-1", "chat-b": "page-1" } },
    "reply-1",
  );

  // Undoing the reply sends chat-1 back to Pa; the store keeps its claim on Page 1.
  const release = heldReply((doc, base) => {
    stored = { ...doc, revision: base + 1, chatPages: { "chat-1": "page-1", "chat-b": "page-1" } };
    return {
      ok: true,
      revision: stored.revision,
      chatPages: { "chat-1": "page-1", "chat-b": "page-1" },
      namedFor: {},
    };
  });
  await act(async () => controller.undo());
  await tick(800);
  // Before that save answers, the person undoes the delete: P is back with chat-b on it.
  await act(async () => controller.undo());
  assert.equal(controller.doc?.chatPages["chat-b"], "p");
  await release();
  await settle();
  assert.deepEqual(
    controller.doc?.chatPages,
    { "chat-1": "page-1", "chat-b": "p" },
    "only what the store changed is applied",
  );
  assert.ok(controller.doc?.pages.some((page) => page.id === "p"));
});

test("a page renamed while a save was on its way keeps the person's name and does not follow its chat again", async () => {
  stored = {
    ...canvas(4, note("a")),
    pages: [
      { id: "page-1", name: "Page 1" },
      { id: "P", name: "Chat A", namedFor: "chat-a" },
    ],
    chatPages: { "chat-a": "page-1" },
  };
  await mount();
  const release = heldReply((doc, base) => {
    stored = { ...doc, revision: base + 1, chatPages: { "chat-a": "P" } };
    return {
      ok: true,
      revision: stored.revision,
      chatPages: { "chat-a": "P" },
      namedFor: { P: "chat-a" },
    };
  });
  await act(async () => controller.change(moveTo("a", 50)));
  await tick(800);
  await act(async () => controller.change((doc) => renamePage(doc, "P", "Bar")));
  await release();
  await settle();
  assert.deepEqual(controller.doc?.pages[1], { id: "P", name: "Bar" });
  assert.equal(controller.doc?.chatPages["chat-a"], "P");
});

test("a reply's change the canvas fetched before hearing whose it was still undoes with the rest of that reply", async () => {
  await mount();
  await act(async () => controller.change(moveTo("a", 10)));
  await tick(800);
  // Aiden has already saved revision 7 by the time the fetch for revision 6 reads the store.
  stored = canvas(7, note("a", 10), note("b", 400), note("c", 800));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 6,
      aidenTurn: "reply-1",
    }),
  );
  await settle();
  assert.deepEqual(ids(controller.doc), ["a", "b", "c"]);
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 7,
      aidenTurn: "reply-1",
    }),
  );
  await settle();

  await act(async () => controller.undo());
  assert.deepEqual(ids(controller.doc), ["a"], "both of the reply's frames go in one undo");
  assert.equal(xOf(controller.doc, "a"), 10);
  await act(async () => controller.undo());
  assert.equal(xOf(controller.doc, "a"), 0, "the person's move before the reply is still undoable");
  assert.equal(controller.canUndo, false);

  // A save's conflict can bring a reply's revision before its announcement too.
  await act(async () => controller.redo());
  await act(async () => controller.redo());
  saveReplies.push(() => ({
    ok: false,
    reason: "conflict",
    doc: canvas(8, note("a", 10), note("b", 400), note("c", 800), note("d", 1200)),
  }));
  await tick(800);
  assert.deepEqual(ids(controller.doc).sort(), ["a", "b", "c", "d"]);
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 8,
      aidenTurn: "reply-2",
    }),
  );
  await settle();
  await act(async () => controller.undo());
  assert.deepEqual(
    ids(controller.doc).sort(),
    ["a", "b", "c"],
    "the second reply's frame undoes on its own",
  );
});

test("another chat's reply is never this chat's undo step, and this chat's redo survives it", async () => {
  await mount();
  await act(async () => controller.change(addNote("mine")));
  await tick(800);
  await act(async () => controller.undo());
  await tick(800);
  assert.equal(controller.canRedo, true);
  // Chat B's reply adds two frames to the shared canvas.
  const base = stored.revision;
  stored = canvas(base + 2, note("a"), note("b-1", 400), note("b-2", 800));
  for (const revision of [base + 1, base + 2]) {
    await act(async () =>
      emitBotTestNotification("designCanvas:updated", {
        workspaceId: "workspace-1",
        chatId: "chat-b",
        revision,
        aidenTurn: "reply-b",
      }),
    );
  }
  await settle();
  assert.deepEqual(ids(controller.doc), ["a", "b-1", "b-2"]);
  assert.equal(controller.canUndo, false, "chat B's frames are not an undo step here");
  await act(async () => controller.redo());
  assert.deepEqual(
    ids(controller.doc).sort(),
    ["a", "b-1", "b-2", "mine"],
    "this chat's redo still comes back, beside B's frames",
  );
  await act(async () => controller.undo());
  assert.deepEqual(
    ids(controller.doc),
    ["a", "b-1", "b-2"],
    "and undo takes back only this chat's own frame",
  );
});

test("a save answered moved drops its edits and names the workspace the chat is in now", async () => {
  const designDirty = () =>
    (document.documentElement.dataset.aidenDirtySources ?? "").split(" ").includes("design");
  await mount();
  saveReplies.push(() => ({ ok: false, reason: "moved", workspaceId: "workspace-2" }));
  await act(async () => controller.change(addNote("b")));
  assert.equal(designDirty(), true);
  await tick(800);
  assert.deepEqual(movedTo, ["workspace-2"]);
  await tick(10_000);
  assert.equal(saves().length, 1, "the edits are not tried again on the old workspace");
  assert.notEqual(controller.status, "saving");
  assert.equal(
    designDirty(),
    false,
    "quitting does not ask about edits that can no longer be saved",
  );
});

test("a moved answer reaching a canvas that has already closed does nothing", async () => {
  const view = await mount();
  let answer!: (reply: SaveReply) => void;
  calls = installBotTestIpc({
    "designCanvas:get": () => structuredClone(stored),
    "designCanvas:save": () => new Promise<SaveReply>((resolve) => (answer = resolve)),
  });
  await act(async () => controller.change(addNote("b")));
  // Something waits for the edit to be saved, and the canvas unmounts before the answer.
  let saved: boolean | undefined;
  const flushed = controller.flush().then((result) => (saved = result));
  await settle();
  view.unmount();
  await act(async () => answer({ ok: false, reason: "moved", workspaceId: "workspace-2" }));
  await settle();
  await flushed;
  assert.equal(saved, false, "the store never got the edit");
  assert.deepEqual(movedTo, []);
  assert.equal(saves().length, 1);
});

test("undoing a reply leaves an edit the person made without a step of its own during it, such as a text frame growing", async () => {
  await mount();
  await aidenSaves(canvas(5, note("a"), note("b", 400)), "reply-1");
  await act(async () => controller.change(moveTo("a", 30), { record: false }));
  await tick(800);
  assert.equal(stored.revision, 6);
  await aidenSaves(canvas(7, note("a", 30), note("b", 400), note("c", 800)), "reply-1");

  await act(async () => controller.undo());
  assert.deepEqual(ids(controller.doc), ["a"], "the reply's frames go in one undo");
  assert.equal(xOf(controller.doc, "a"), 30, "and the person's edit stays");
  assert.equal(controller.canUndo, false);
  await act(async () => controller.redo());
  assert.deepEqual(ids(controller.doc), ["a", "b", "c"]);
  assert.equal(xOf(controller.doc, "a"), 30);
});

test("the person's edit between two of a reply's changes, or another reply, starts a new undo step", async () => {
  await mount();
  await aidenSaves(canvas(5, note("a"), note("b", 400)), "reply-1");
  await act(async () => controller.change(moveTo("b", 500)));
  await tick(800);
  await aidenSaves(canvas(7, note("a"), note("b", 500), note("c", 800)), "reply-1");
  await aidenSaves(
    canvas(8, note("a"), note("b", 500), note("c", 800), note("d", 1200)),
    "reply-2",
  );

  await act(async () => controller.undo());
  assert.deepEqual(ids(controller.doc), ["a", "b", "c"], "the second reply's change undoes alone");
  await act(async () => controller.undo());
  assert.deepEqual(
    ids(controller.doc),
    ["a", "b"],
    "then the first reply's change after the person's edit",
  );
  await act(async () => controller.undo());
  assert.equal(xOf(controller.doc, "b"), 400, "then the person's move");
  await act(async () => controller.undo());
  assert.deepEqual(ids(controller.doc), ["a"], "then the reply's first change");
  assert.equal(controller.canUndo, false);
});

test("a change no reply announced is carried into the history instead of becoming undoable", async () => {
  await mount();
  await act(async () => controller.change(moveTo("a", 10)));
  await tick(800);
  // Revision 6 came from another window, 7 from Aiden: together they are not one reply's.
  stored = canvas(7, note("a", 10), note("other", 400), note("aiden", 800));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 6,
    }),
  );
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 7,
      aidenTurn: "reply-1",
    }),
  );
  await settle();
  assert.deepEqual(ids(controller.doc), ["a", "other", "aiden"]);

  await act(async () => controller.undo());
  assert.deepEqual(ids(controller.doc), ["a", "other", "aiden"]);
  assert.equal(
    xOf(controller.doc, "a"),
    0,
    "the person's own move undoes, and nothing of theirs or Aiden's goes",
  );
  assert.equal(controller.canUndo, false);
});

test("a visual the person sent to the open canvas undoes as their own step, one send at a time", async () => {
  await mount();
  await act(async () => controller.change(moveTo("a", 10)));
  await tick(800);
  // Two Send to canvas placements land in main, each announced as the person's own step.
  for (const [revision, frames] of [
    [6, [note("a", 10), note("sent-1", 400)]],
    [7, [note("a", 10), note("sent-1", 400), note("sent-2", 800)]],
  ] as const) {
    stored = canvas(revision, ...frames);
    await act(async () =>
      emitBotTestNotification("designCanvas:updated", {
        workspaceId: "workspace-1",
        chatId: "chat-1",
        revision,
        step: `send-to-canvas:${revision}`,
      }),
    );
    await settle();
  }
  assert.deepEqual(ids(controller.doc), ["a", "sent-1", "sent-2"]);

  await act(async () => controller.undo());
  assert.deepEqual(ids(controller.doc), ["a", "sent-1"], "undo takes back only the latest send");
  await act(async () => controller.undo());
  assert.deepEqual(ids(controller.doc), ["a"]);
  assert.equal(xOf(controller.doc, "a"), 10, "the move before the sends stays");
  await tick(800);
  assert.deepEqual(ids(stored), ["a"], "the undone frames are saved off the canvas");

  await act(async () => controller.redo());
  assert.deepEqual(ids(controller.doc), ["a", "sent-1"]);
});

test("a save the app cannot deliver reports an error and waits for the next edit instead of retrying forever", async () => {
  await mount();
  saveReplies.push(() => {
    throw new Error("chat is gone");
  });
  await act(async () => controller.change(moveTo("a", 10)));
  await tick(800);
  assert.equal(controller.status, "error");
  await tick(10_000);
  assert.equal(saves().length, 1, "no retry loop");

  await act(async () => controller.change(addNote("b")));
  await tick(800);
  assert.equal(saves().length, 2);
  const [, doc] = saves()[1]!.args as [string, DesignCanvas, number];
  assert.equal(xOf(doc, "a"), 10, "the failed edit is still saved");
  assert.deepEqual(ids(doc), ["a", "b"]);
  assert.equal(controller.status, "ready");
});

test("an update from elsewhere that lands while a save is in flight is fetched once the save is done", async () => {
  await mount();
  saveReplies.push((doc, base) => {
    // Another window saves straight after this one, while this save is still on its way back.
    stored = canvas(base + 2, ...doc.frames, note("remote", 900));
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: base + 2,
    });
    return { ok: true, revision: base + 1 };
  });
  await act(async () => controller.change(moveTo("a", 10)));
  await tick(800);
  await settle();
  assert.deepEqual(ids(controller.doc), ["a", "remote"]);
  assert.equal(xOf(controller.doc, "a"), 10);
});

test("an update announced while the initial read is still in flight is refetched as soon as the read lands", async () => {
  let resolveInitialGet!: (doc: DesignCanvas) => void;
  let firstRead = true;
  stored = canvas(0);
  calls = installBotTestIpc({
    "designCanvas:get": () => {
      if (firstRead) {
        firstRead = false;
        return new Promise<DesignCanvas>((resolve) => {
          resolveInitialGet = resolve;
        });
      }
      return structuredClone(stored);
    },
    "designCanvas:save": (_chatId, doc, base) => {
      stored = { ...(doc as DesignCanvas), revision: (base as number) + 1 };
      return { ok: true, revision: stored.revision };
    },
  });

  render(<Probe chatId="chat-1" />);
  await settle();
  assert.equal(controller.status, "loading");

  // Main's designPagesOnEntry saves revision 1 and broadcasts before the initial get resolves.
  stored = canvas(1, note("entry-page"));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 1,
    }),
  );
  await act(async () => resolveInitialGet(canvas(0)));
  await settle();

  assert.equal(gets().length, 2, "the stale initial revision triggers an immediate refetch");
  assert.equal(controller.doc?.revision, 1);
  assert.deepEqual(ids(controller.doc), ["entry-page"]);
});

test("saving now says whether the stored canvas caught up, so readers of it can wait or stop", async () => {
  await mount();
  await act(async () => controller.change(addNote("b")));
  let saved: boolean | undefined;
  await act(async () => {
    saved = await controller.flush();
  });
  assert.equal(saved, true);
  assert.deepEqual(ids(stored), ["a", "b"], "main now reads the new frame");

  saveReplies.push(() => ({ ok: false, reason: "invalid", issues: ["too big"] }));
  await act(async () => controller.change(addNote("c")));
  await act(async () => {
    saved = await controller.flush();
  });
  assert.equal(saved, false, "the stored canvas is still missing c");
  assert.deepEqual(ids(stored), ["a", "b"]);
  assert.deepEqual(ids(controller.doc), ["a", "b", "c"], "the unsaved edit is kept on screen");

  await act(async () => controller.change(moveTo("c", 30)));
  await act(async () => {
    saved = await controller.flush();
  });
  assert.equal(saved, true, "the next save takes the kept edit with it");
  assert.deepEqual(ids(stored), ["a", "b", "c"]);
});

test("closing while a save is in flight flushes edits added during that save and clears the guard once landed", async () => {
  const dataset = document.documentElement.dataset;
  const designDirty = () => (dataset.aidenDirtySources ?? "").split(" ").includes("design");
  let resolveFirstSave!: (reply: SaveReply) => void;
  let firstSave = true;
  calls = installBotTestIpc({
    "designCanvas:get": () => structuredClone(stored),
    "designCanvas:save": (_chatId, doc, base) => {
      if (firstSave) {
        firstSave = false;
        return new Promise<SaveReply>((resolve) => {
          resolveFirstSave = resolve;
        });
      }
      stored = { ...(doc as DesignCanvas), revision: (base as number) + 1 };
      return { ok: true, revision: stored.revision };
    },
  });

  const view = await mount();
  await act(async () => controller.change(moveTo("a", 40)));
  await tick(DESIGN_CANVAS_SAVE_DELAY_MS);
  assert.equal(saves().length, 1, "first save is in flight");

  // A second edit arrives while the first save is still in flight, then the canvas unmounts.
  await act(async () => controller.change(addNote("b")));
  assert.equal(designDirty(), true);
  view.unmount();
  await settle();
  assert.equal(saves().length, 1, "waits for the in-flight save before sending the follow-up");

  await act(async () => {
    stored = canvas(5, note("a", 40));
    resolveFirstSave({ ok: true, revision: 5 });
  });
  await settle();

  assert.equal(saves().length, 2, "follow-up edit saves immediately once the first save settles");
  const [, secondDoc, secondBase] = saves()[1]!.args as [string, DesignCanvas, number];
  assert.equal(secondBase, 5);
  assert.deepEqual(ids(secondDoc), ["a", "b"]);
  assert.equal(xOf(secondDoc, "a"), 40);
  assert.equal(designDirty(), false, "guard clears once all closed edits are saved");
});

test("retry backoff timer is cancelled once a teardown flush succeeds, so no late retry fires", async () => {
  const view = await mount();
  saveReplies.push(() => {
    throw new Error("store busy");
  });
  await act(async () => controller.change(addNote("b")));
  view.unmount();
  await settle();
  assert.equal(saves().length, 1, "initial close flush failed and scheduled backoff");

  // Before the first backoff delay elapses, a teardown flush succeeds.
  await tick(DESIGN_CANVAS_CLOSED_RETRY_MS[0]! / 2);
  await act(async () => {
    await window.__aidenFlushPendingSaves?.();
  });
  await settle();
  assert.equal(saves().length, 2);
  assert.deepEqual(ids(stored), ["a", "b"]);

  // Advancing past every closed retry window must not trigger any further save attempts.
  for (const delay of DESIGN_CANVAS_CLOSED_RETRY_MS) await tick(delay);
  await tick(60_000);
  assert.equal(saves().length, 2, "cancelled retry backoff timer never fires after disposal");
});

test("a failed save recovers via explicit flush without needing another edit", async () => {
  const dataset = document.documentElement.dataset;
  const designDirty = () => (dataset.aidenDirtySources ?? "").split(" ").includes("design");
  await mount();
  saveReplies.push(() => {
    throw new Error("temporary failure");
  });

  await act(async () => controller.change(moveTo("a", 75)));
  await tick(DESIGN_CANVAS_SAVE_DELAY_MS);
  assert.equal(controller.status, "error");
  assert.equal(designDirty(), true);

  let flushed = false;
  await act(async () => {
    flushed = await controller.flush();
  });
  assert.equal(flushed, true);
  assert.equal(controller.status, "ready");
  assert.equal(designDirty(), false);
  assert.equal(xOf(stored, "a"), 75);
});

test("a person's own edit ends unsettled late-announcement tracking, and a non-reply announcement settles it cleanly", async () => {
  await mount();
  // Revision 6 is fetched before its announcement arrives, so history is unsettled.
  stored = canvas(6, note("a"), note("b", 400));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 5,
      aidenTurn: "reply-1",
    }),
  );
  await settle();
  assert.deepEqual(ids(controller.doc), ["a", "b"]);

  // A recorded edit by the person ends unsettled history rebuild before revision 6 is announced.
  await act(async () => controller.change(moveTo("a", 25)));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 6,
      aidenTurn: "reply-1",
    }),
  );
  await settle();

  // Undo reverts only the person's move; the previously fetched frame stays carried rather than rebuilt.
  await act(async () => controller.undo());
  assert.equal(xOf(controller.doc, "a"), 0);
  assert.deepEqual(ids(controller.doc), ["a", "b"]);
  assert.equal(controller.canUndo, false);
});

test("closing while still loading disposes immediately and ignores late load settlement", async () => {
  let rejectLoad!: (error: Error) => void;
  calls = installBotTestIpc({
    "designCanvas:get": () =>
      new Promise<DesignCanvas>((_resolve, reject) => {
        rejectLoad = reject;
      }),
    "designCanvas:save": () => ({ ok: true, revision: 1 }),
  });

  const view = render(<Probe chatId="chat-1" />);
  await settle();
  assert.equal(controller.status, "loading");
  view.unmount();
  await settle();

  rejectLoad(new Error("aborted"));
  await settle();
  assert.equal(saves().length, 0);
  assert.equal(document.documentElement.dataset.aidenDirty ?? "0", "0");
});

test("reducer: closed retry backoff schedule, cancellation on flush/dispose, and double-conflict recovery", () => {
  const initialDoc = canvas(4, note("a"));
  let state = createInitialDesignCanvasSyncState();
  state = reduceDesignCanvasSync(state, { type: "load_succeeded", doc: initialDoc }).state;
  assert.equal(selectDesignCanvasView(state).status, "ready");
  assert.deepEqual(selectDesignCanvasGuard(state), { dirty: false, saving: false });

  // Edit schedules an 800 ms debounce timer and marks the guard dirty.
  const edit = reduceDesignCanvasSync(state, {
    type: "change",
    mutate: addNote("b"),
    recordHistory: true,
  });
  state = edit.state;
  assert.deepEqual(edit.effects, [
    { type: "schedule_timer", timer: { kind: "debounce", delayMs: DESIGN_CANVAS_SAVE_DELAY_MS } },
  ]);
  assert.deepEqual(selectDesignCanvasGuard(state), { dirty: true, saving: false });

  // Disposing with unsent edits cancels the debounce timer, unsubscribes, and starts an immediate close save.
  const closing = reduceDesignCanvasSync(state, { type: "dispose" });
  state = closing.state;
  assert.equal(state.lifecycle, "closing");
  assert.deepEqual(
    closing.effects.map((effect) => effect.type),
    ["unsubscribe", "cancel_timer", "start_save"],
  );
  assert.deepEqual(selectDesignCanvasGuard(state), { dirty: false, saving: true });

  // Calling dispose again while closing is a no-op.
  assert.deepEqual(reduceDesignCanvasSync(state, { type: "dispose" }).effects, []);

  // Walk through every retry backoff delay in DESIGN_CANVAS_CLOSED_RETRY_MS.
  const scheduledDelays: number[] = [];
  for (let index = 0; index < DESIGN_CANVAS_CLOSED_RETRY_MS.length; index += 1) {
    const failed = reduceDesignCanvasSync(state, { type: "save_failed" });
    state = failed.state;
    assert.equal(failed.effects.length, 1);
    assert.equal(failed.effects[0]!.type, "schedule_timer");
    if (failed.effects[0]!.type === "schedule_timer") {
      assert.equal(failed.effects[0]!.timer.kind, "closed_retry");
      scheduledDelays.push(failed.effects[0]!.timer.delayMs);
    }
    const retry = reduceDesignCanvasSync(state, { type: "closed_retry_fired" });
    state = retry.state;
    assert.deepEqual(
      retry.effects.map((effect) => effect.type),
      ["start_save"],
    );
  }
  assert.deepEqual(scheduledDelays, [...DESIGN_CANVAS_CLOSED_RETRY_MS]);

  // After the final retry fails, backoff is exhausted: no more timers, guard stays dirty.
  const exhausted = reduceDesignCanvasSync(state, { type: "save_failed" });
  state = exhausted.state;
  assert.deepEqual(exhausted.effects, []);
  assert.equal(state.lifecycle, "closing");
  assert.equal(state.timer, null);
  assert.deepEqual(selectDesignCanvasGuard(state), { dirty: true, saving: false });

  // A subsequent lifecycle flush that conflicts twice re-enters error without looping, then succeeds on next flush.
  const flush1 = reduceDesignCanvasSync(state, { type: "flush_requested" });
  state = flush1.state;
  assert.deepEqual(
    flush1.effects.map((effect) => effect.type),
    ["start_save"],
  );
  const conflict1 = reduceDesignCanvasSync(state, {
    type: "save_conflicted",
    doc: canvas(5, note("a"), note("c")),
  });
  state = conflict1.state;
  assert.deepEqual(
    conflict1.effects.map((effect) => effect.type),
    ["start_save"],
  );
  const conflict2 = reduceDesignCanvasSync(state, {
    type: "save_conflicted",
    doc: canvas(6, note("a"), note("c"), note("d")),
  });
  state = conflict2.state;
  assert.deepEqual(
    conflict2.effects,
    [],
    "exhausted closed session does not restart backoff on double conflict",
  );
  assert.equal(isDesignCanvasFlushComplete(state), false);

  const flush2 = reduceDesignCanvasSync(state, { type: "flush_requested" });
  state = flush2.state;
  const saved = reduceDesignCanvasSync(state, { type: "save_succeeded", revision: 7 });
  state = saved.state;
  assert.equal(state.lifecycle, "disposed");
  assert.deepEqual(saved.effects, [{ type: "finish" }]);
  assert.deepEqual(selectDesignCanvasGuard(state), { dirty: false, saving: false });
  assert.equal(isDesignCanvasFlushComplete(state), true);

  // Late timer events after disposal are strictly ignored.
  assert.deepEqual(reduceDesignCanvasSync(state, { type: "closed_retry_fired" }).effects, []);
  assert.deepEqual(reduceDesignCanvasSync(state, { type: "debounce_fired" }).effects, []);
});

test("reducer: flush during closed retry backoff cancels the pending retry timer and finishes on save", () => {
  let state = createInitialDesignCanvasSyncState();
  state = reduceDesignCanvasSync(state, {
    type: "load_succeeded",
    doc: canvas(4, note("a")),
  }).state;
  state = reduceDesignCanvasSync(state, {
    type: "change",
    mutate: addNote("b"),
    recordHistory: true,
  }).state;
  state = reduceDesignCanvasSync(state, { type: "dispose" }).state;
  state = reduceDesignCanvasSync(state, { type: "save_failed" }).state;
  assert.equal(state.timer?.kind, "closed_retry");

  const flush = reduceDesignCanvasSync(state, { type: "flush_requested" });
  state = flush.state;
  assert.deepEqual(
    flush.effects.map((effect) => effect.type),
    ["cancel_timer", "start_save"],
  );
  assert.equal(state.timer, null);

  const done = reduceDesignCanvasSync(state, { type: "save_succeeded", revision: 5 });
  state = done.state;
  assert.equal(state.lifecycle, "disposed");
  assert.deepEqual(done.effects, [{ type: "finish" }]);
});

test("reducer: late revision announcement settles unsettled history and forgets old revision entries", () => {
  let state = createInitialDesignCanvasSyncState();
  state = reduceDesignCanvasSync(state, {
    type: "load_succeeded",
    doc: canvas(4, note("a")),
  }).state;
  // Announce revision 5 as reply-1, then refetch directly to revision 6 before revision 6 is announced.
  const ann5 = reduceDesignCanvasSync(state, {
    type: "announcement",
    revision: 5,
    aidenTurn: "reply-1",
  });
  state = ann5.state;
  assert.deepEqual(ann5.effects, [{ type: "refetch" }]);

  const fetch6 = reduceDesignCanvasSync(state, {
    type: "refetch_succeeded",
    doc: canvas(6, note("a"), note("b", 400)),
  });
  state = fetch6.state;
  assert.ok(state.unsettled !== null, "history waits for revision 6's announcement");
  assert.equal(selectDesignCanvasView(state).canUndo, false);

  // Late announcement for revision 6 with the same reply settles unsettled history into one undo step.
  const ann6 = reduceDesignCanvasSync(state, {
    type: "announcement",
    revision: 6,
    aidenTurn: "reply-1",
  });
  state = ann6.state;
  assert.deepEqual(ann6.effects, [], "already-held revision does not trigger a refetch");
  assert.equal(
    state.unsettled,
    null,
    "unsettled history settled once all revisions were announced",
  );
  assert.equal(state.aidenRevisions.size, 0, "old revision announcements pruned after settling");
  assert.equal(selectDesignCanvasView(state).canUndo, true);
});

test("an edit whose debounce elapses while a slow save is in flight saves immediately once that save settles", async () => {
  let resolveFirstSave!: (reply: SaveReply) => void;
  let saveCount = 0;
  calls = installBotTestIpc({
    "designCanvas:get": () => structuredClone(stored),
    "designCanvas:save": (_chatId, doc, base) => {
      saveCount += 1;
      if (saveCount === 1) {
        return new Promise<SaveReply>((resolve) => {
          resolveFirstSave = resolve;
        });
      }
      stored = { ...(doc as DesignCanvas), revision: (base as number) + 1 };
      return { ok: true, revision: stored.revision };
    },
  });

  await mount();
  await act(async () => controller.change(moveTo("a", 40)));
  await tick(DESIGN_CANVAS_SAVE_DELAY_MS);
  assert.equal(saves().length, 1, "first save is in flight");

  // A newer edit arrives during the slow save, and its full 800 ms debounce elapses before save #1 returns.
  await act(async () => controller.change(addNote("b")));
  await tick(DESIGN_CANVAS_SAVE_DELAY_MS);
  assert.equal(saves().length, 1, "active saves never overlap while save #1 is still in flight");

  // Once save #1 lands, the already-aged edit saves immediately without waiting another 800 ms.
  await act(async () => {
    stored = canvas(5, note("a", 40));
    resolveFirstSave({ ok: true, revision: 5 });
  });
  await settle();

  assert.equal(saves().length, 2, "already-aged edit saves immediately upon settlement");
  const [, secondDoc, secondBase] = saves()[1]!.args as [string, DesignCanvas, number];
  assert.equal(secondBase, 5);
  assert.deepEqual(ids(secondDoc), ["a", "b"]);
  assert.equal(xOf(secondDoc, "a"), 40);
  assert.equal(controller.status, "ready");
});

test("a flush queued during a failing flush-origin or backoff-origin save makes an immediate follow-up attempt", async () => {
  let rejectFirstFlush!: (error: Error) => void;
  let saveCount = 0;
  calls = installBotTestIpc({
    "designCanvas:get": () => structuredClone(stored),
    "designCanvas:save": (_chatId, doc, base) => {
      saveCount += 1;
      if (saveCount === 1) {
        return new Promise<SaveReply>((_resolve, reject) => {
          rejectFirstFlush = reject;
        });
      }
      stored = { ...(doc as DesignCanvas), revision: (base as number) + 1 };
      return { ok: true, revision: stored.revision };
    },
  });

  await mount();
  await act(async () => controller.change(moveTo("a", 85)));

  // First flush starts a "flush"-origin save; a second flush queues while it is in flight.
  let firstFlushPromise!: Promise<boolean>;
  let secondFlushPromise!: Promise<boolean>;
  await act(async () => {
    firstFlushPromise = controller.flush();
    secondFlushPromise = controller.flush();
  });
  assert.equal(saves().length, 1, "queued flush waits for the active flush save");

  await act(async () => {
    rejectFirstFlush(new Error("transient store busy"));
  });
  const [firstResult, secondResult] = await Promise.all([firstFlushPromise, secondFlushPromise]);
  await settle();

  assert.equal(
    saves().length,
    2,
    "queued flush immediately retries restored edits after flush failure",
  );
  assert.equal(firstResult, true);
  assert.equal(secondResult, true);
  assert.equal(xOf(stored, "a"), 85);
  assert.equal(controller.status, "ready");

  // Also verify a flush queued while a closed retry backoff save fails retries immediately rather than waiting for backoff.
  let rejectBackoffSave!: (error: Error) => void;
  let closeAttempt = 0;
  calls = installBotTestIpc({
    "designCanvas:get": () => structuredClone(stored),
    "designCanvas:save": (_chatId, doc, base) => {
      closeAttempt += 1;
      if (closeAttempt === 1) throw new Error("initial close failed");
      if (closeAttempt === 2) {
        return new Promise<SaveReply>((_resolve, reject) => {
          rejectBackoffSave = reject;
        });
      }
      stored = { ...(doc as DesignCanvas), revision: (base as number) + 1 };
      return { ok: true, revision: stored.revision };
    },
  });

  cleanup();
  const view = await mount("chat-2");
  await act(async () => controller.change(addNote("b")));
  view.unmount();
  await settle();
  assert.equal(saves().length, 1, "initial close failed and scheduled backoff");

  await tick(DESIGN_CANVAS_CLOSED_RETRY_MS[0]!);
  assert.equal(saves().length, 2, "first backoff retry is now in flight");

  let teardownFlush!: Promise<void>;
  await act(async () => {
    teardownFlush = window.__aidenFlushPendingSaves!();
  });
  assert.equal(saves().length, 2, "teardown flush queues behind active backoff save");

  await act(async () => {
    rejectBackoffSave(new Error("backoff save failed"));
  });
  await teardownFlush;
  await settle();

  assert.equal(
    saves().length,
    3,
    "queued teardown flush retries immediately without waiting for the next backoff",
  );
  assert.deepEqual(ids(stored), ["a", "b"]);
});

test("save_refused with newer unsent edits and a queued flush immediately attempts the newer canvas", async () => {
  let resolveRefusedSave!: (reply: SaveReply) => void;
  let saveCount = 0;
  calls = installBotTestIpc({
    "designCanvas:get": () => structuredClone(stored),
    "designCanvas:save": (_chatId, doc, base) => {
      saveCount += 1;
      if (saveCount === 1) {
        return new Promise<SaveReply>((resolve) => {
          resolveRefusedSave = resolve;
        });
      }
      stored = { ...(doc as DesignCanvas), revision: (base as number) + 1 };
      return { ok: true, revision: stored.revision };
    },
  });

  await mount();
  await act(async () => controller.change(addNote("c")));
  await tick(DESIGN_CANVAS_SAVE_DELAY_MS);
  assert.equal(saves().length, 1, "first save is in flight");

  // A newer edit arrives after the refused batch started, then an explicit flush queues behind save #1.
  await act(async () => controller.change(moveTo("c", 30)));
  let flushPromise!: Promise<boolean>;
  await act(async () => {
    flushPromise = controller.flush();
  });
  assert.equal(saves().length, 1, "flush waits for active save to settle");

  await act(async () => {
    resolveRefusedSave({ ok: false, reason: "invalid", issues: ["too big"] });
  });
  const flushed = await flushPromise;
  await settle();

  assert.equal(
    saves().length,
    2,
    "newer unsent edits trigger an immediate follow-up save after refusal",
  );
  assert.equal(flushed, true);
  assert.equal(controller.status, "ready");
  assert.deepEqual(ids(stored), ["a", "c"]);
  assert.equal(xOf(stored, "c"), 30);
});

test("disposing during a failing flush-origin save retries immediately instead of deferring to close backoff", async () => {
  const dataset = document.documentElement.dataset;
  const designDirty = () => (dataset.aidenDirtySources ?? "").split(" ").includes("design");
  let rejectFlush!: (error: Error) => void;
  let saveCount = 0;
  calls = installBotTestIpc({
    "designCanvas:get": () => structuredClone(stored),
    "designCanvas:save": (_chatId, doc, base) => {
      saveCount += 1;
      if (saveCount === 1) {
        return new Promise<SaveReply>((_resolve, reject) => {
          rejectFlush = reject;
        });
      }
      stored = { ...(doc as DesignCanvas), revision: (base as number) + 1 };
      return { ok: true, revision: stored.revision };
    },
  });

  const view = await mount();
  await act(async () => controller.change(addNote("b")));
  let flushPromise!: Promise<boolean>;
  await act(async () => {
    flushPromise = controller.flush();
  });
  assert.equal(saves().length, 1, "flush save is in flight");

  view.unmount();
  await settle();
  assert.equal(saves().length, 1, "dispose waits for the active flush save");

  await act(async () => {
    rejectFlush(new Error("transient flush error"));
  });
  await flushPromise;
  await settle();

  assert.equal(
    saves().length,
    2,
    "close retry runs immediately upon flush failure without waiting for backoff",
  );
  assert.deepEqual(ids(stored), ["a", "b"]);
  assert.equal(designDirty(), false, "guard clears once the immediate close attempt succeeds");
});

/** A loaded session with one recorded edit whose save is on its way. */
function savingState() {
  let state = createInitialDesignCanvasSyncState();
  state = reduceDesignCanvasSync(state, {
    type: "load_succeeded",
    doc: canvas(4, note("a")),
  }).state;
  state = reduceDesignCanvasSync(state, {
    type: "change",
    mutate: addNote("b"),
    recordHistory: true,
  }).state;
  state = reduceDesignCanvasSync(state, { type: "debounce_fired" }).state;
  assert.equal(state.savePhase.kind, "saving");
  return state;
}
const effectTypes = (transition: { effects: readonly { type: string }[] }) =>
  transition.effects.map((effect) => effect.type);

test("reducer: a save answered moved seals the open canvas, so nothing more is saved, fetched or undone there", () => {
  let state = savingState();
  // An announcement newer than the stored canvas is waiting for the save to land.
  state = reduceDesignCanvasSync(state, { type: "announcement", revision: 9 }).state;
  assert.equal(selectDesignCanvasView(state).canUndo, true);

  const moved = reduceDesignCanvasSync(state, { type: "save_moved", workspaceId: "ws-2" });
  state = moved.state;
  assert.deepEqual(effectTypes(moved), ["unsubscribe", "finish", "moved"]);
  assert.deepEqual(moved.effects[moved.effects.length - 1], { type: "moved", workspaceId: "ws-2" });
  assert.deepEqual(selectDesignCanvasGuard(state), { dirty: false, saving: false });
  const view = selectDesignCanvasView(state);
  assert.equal(view.status, "ready");
  assert.equal(
    view.canUndo,
    false,
    "the dropped edits cannot be undone into a canvas that is gone",
  );
  assert.equal(view.canRedo, false);
  assert.equal(isDesignCanvasFlushComplete(state), false, "the edits never reached the store");

  for (const event of [
    { type: "change", mutate: addNote("c"), recordHistory: true },
    { type: "undo" },
    { type: "redo" },
    { type: "announcement", revision: 12, aidenTurn: "reply-9" },
    { type: "refetch_succeeded", doc: canvas(12, note("x")) },
    { type: "debounce_fired" },
    { type: "closed_retry_fired" },
    { type: "flush_requested" },
    { type: "save_succeeded", revision: 13 },
    { type: "save_moved", workspaceId: "ws-3" },
    { type: "dispose" },
  ] as const) {
    const after = reduceDesignCanvasSync(state, event);
    assert.equal(after.state, state, `${event.type} after a move changes nothing`);
    assert.deepEqual(after.effects, [], `${event.type} after a move does nothing`);
  }
});

test("reducer: a moved answer drops newer edits, their debounce and any queued flush with the rest", () => {
  for (const queued of ["none", "debounce_fired", "flush_requested"] as const) {
    let state = savingState();
    state = reduceDesignCanvasSync(state, {
      type: "change",
      mutate: addNote("c"),
      recordHistory: true,
    }).state;
    if (queued !== "none") state = reduceDesignCanvasSync(state, { type: queued }).state;
    const timerWasArmed = state.timer !== null;
    assert.equal(timerWasArmed, queued === "none");

    const moved = reduceDesignCanvasSync(state, { type: "save_moved", workspaceId: "ws-2" });
    assert.deepEqual(
      effectTypes(moved),
      [...(timerWasArmed ? ["cancel_timer"] : []), "unsubscribe", "finish", "moved"],
      `queued: ${queued}`,
    );
    assert.equal(moved.state.unsent.length, 0);
    assert.equal(moved.state.timer, null);
    assert.deepEqual(selectDesignCanvasGuard(moved.state), { dirty: false, saving: false });
    assert.equal(selectDesignCanvasView(moved.state).canUndo, false);
    // Nothing the old session still holds can start another save.
    assert.deepEqual(reduceDesignCanvasSync(moved.state, { type: "debounce_fired" }).effects, []);
    assert.deepEqual(reduceDesignCanvasSync(moved.state, { type: "flush_requested" }).effects, []);
  }
});

test("reducer: a moved answer after a failed save clears the error but still leaves the flush incomplete", () => {
  let state = savingState();
  state = reduceDesignCanvasSync(state, { type: "save_failed" }).state;
  assert.equal(selectDesignCanvasView(state).status, "error");
  const retry = reduceDesignCanvasSync(state, { type: "flush_requested" });
  assert.deepEqual(effectTypes(retry), ["start_save"]);
  const moved = reduceDesignCanvasSync(retry.state, { type: "save_moved", workspaceId: "ws-2" });
  assert.deepEqual(moved.effects[moved.effects.length - 1], { type: "moved", workspaceId: "ws-2" });
  assert.notEqual(
    selectDesignCanvasView(moved.state).status,
    "error",
    "no error about edits that are gone",
  );
  assert.deepEqual(selectDesignCanvasGuard(moved.state), { dirty: false, saving: false });
  assert.equal(isDesignCanvasFlushComplete(moved.state), false);
});

test("reducer: a moved answer reaching a closing canvas ends it without opening another workspace", () => {
  const closingCases = {
    "the close save": (state: ReturnType<typeof savingState>) =>
      reduceDesignCanvasSync(state, { type: "dispose" }).state,
    "a closed retry": (state: ReturnType<typeof savingState>) => {
      let next = reduceDesignCanvasSync(state, { type: "dispose" }).state;
      // The close queued behind the save tries again at once; the second failure waits.
      next = reduceDesignCanvasSync(next, { type: "save_failed" }).state;
      assert.equal(next.savePhase.kind, "saving");
      next = reduceDesignCanvasSync(next, { type: "save_failed" }).state;
      assert.equal(next.timer?.kind, "closed_retry");
      return reduceDesignCanvasSync(next, { type: "closed_retry_fired" }).state;
    },
    "a conflict replay": (state: ReturnType<typeof savingState>) => {
      let next = reduceDesignCanvasSync(state, {
        type: "save_conflicted",
        doc: canvas(5, note("a"), note("z")),
      }).state;
      assert.equal(next.savePhase.kind === "saving" && next.savePhase.save.replayed, true);
      next = reduceDesignCanvasSync(next, { type: "dispose" }).state;
      assert.equal(next.flushQueuedWhileSaving, true);
      return next;
    },
  };
  for (const [name, close] of Object.entries(closingCases)) {
    const state = close(savingState());
    assert.equal(state.lifecycle, "closing", name);
    const moved = reduceDesignCanvasSync(state, { type: "save_moved", workspaceId: "ws-2" });
    assert.deepEqual(effectTypes(moved), ["finish"], name);
    assert.equal(moved.state.unsent.length, 0, name);
    assert.deepEqual(selectDesignCanvasGuard(moved.state), { dirty: false, saving: false }, name);
    assert.equal(
      isDesignCanvasFlushComplete(moved.state),
      false,
      `${name}: the dropped edits were never kept`,
    );
    assert.deepEqual(
      reduceDesignCanvasSync(moved.state, { type: "flush_requested" }).effects,
      [],
      name,
    );
    assert.deepEqual(reduceDesignCanvasSync(moved.state, { type: "dispose" }).effects, [], name);
  }
});

test("reducer: a moved answer with no save on its way is ignored", () => {
  let state = createInitialDesignCanvasSyncState();
  state = reduceDesignCanvasSync(state, {
    type: "load_succeeded",
    doc: canvas(4, note("a")),
  }).state;
  state = reduceDesignCanvasSync(state, {
    type: "change",
    mutate: addNote("b"),
    recordHistory: true,
  }).state;
  const stale = reduceDesignCanvasSync(state, { type: "save_moved", workspaceId: "ws-2" });
  assert.equal(stale.state, state);
  assert.deepEqual(stale.effects, []);
});

test("reducer: another chat's change between two of a reply's revisions keeps them out of one undo step", () => {
  let state = createInitialDesignCanvasSyncState();
  state = reduceDesignCanvasSync(state, {
    type: "load_succeeded",
    doc: canvas(4, note("a")),
  }).state;
  state = reduceDesignCanvasSync(state, {
    type: "announcement",
    revision: 5,
    aidenTurn: "reply-1",
  }).state;
  state = reduceDesignCanvasSync(state, {
    type: "refetch_succeeded",
    doc: canvas(7, note("a"), note("b", 400), note("other", 800), note("c", 1200)),
  }).state;
  assert.ok(state.unsettled !== null, "revisions 6 and 7 may still be reply-1's");
  // Revision 6 came from another chat of the workspace: announced without a turn or step.
  state = reduceDesignCanvasSync(state, { type: "announcement", revision: 6 }).state;
  assert.equal(state.unsettled, null, "one other writer is enough to know it was not one reply");
  state = reduceDesignCanvasSync(state, {
    type: "announcement",
    revision: 7,
    aidenTurn: "reply-1",
  }).state;
  assert.equal(state.unsettled, null);
  assert.equal(
    selectDesignCanvasView(state).canUndo,
    false,
    "revisions 5 to 7 are carried, not undoable",
  );
  assert.deepEqual(ids(state.local ?? undefined), ["a", "b", "other", "c"]);
});

test("saving now answered moved says the edits were not saved, while quitting still does not ask about them", async () => {
  const designDirty = () =>
    (document.documentElement.dataset.aidenDirtySources ?? "").split(" ").includes("design");
  await mount();
  saveReplies.push(() => ({ ok: false, reason: "moved", workspaceId: "workspace-2" }));
  await act(async () => controller.change(addNote("b")));
  let saved!: boolean;
  await act(async () => {
    saved = await controller.flush();
  });
  assert.equal(saved, false, "main's copy does not have the edit");
  assert.deepEqual(movedTo, ["workspace-2"]);
  assert.equal(designDirty(), false);
  await tick(10_000);
  assert.equal(saves().length, 1, "the edit is not tried again");
});

test("an undo or an update for the old workspace before the moved canvas unmounts saves and fetches nothing", async () => {
  const designDirty = () =>
    (document.documentElement.dataset.aidenDirtySources ?? "").split(" ").includes("design");
  const view = await mount();
  saveReplies.push(() => ({ ok: false, reason: "moved", workspaceId: "workspace-2" }));
  await act(async () => controller.change(addNote("b")));
  await tick(800);
  assert.deepEqual(movedTo, ["workspace-2"]);
  assert.equal(controller.canUndo, false);

  await act(async () => controller.undo());
  await act(async () => controller.change(addNote("c")));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-b",
      revision: 9,
    }),
  );
  await tick(800);
  assert.equal(designDirty(), false);
  view.unmount();
  await settle();
  assert.equal(saves().length, 1, "nothing more is saved to the workspace the chat left");
  assert.equal(
    gets().length,
    1,
    "the canvas of the workspace the chat is in now is not read into this one",
  );
});

test("a new onMoved is heard without starting the canvas over", async () => {
  const heard: string[] = [];
  function MovedProbe({ label }: { label: string }) {
    controller = useDesignCanvas("workspace-1", "chat-1", {
      onMoved: (id) => heard.push(`${label}:${id}`),
    });
    return null;
  }
  const view = render(<MovedProbe label="first" />);
  await settle();
  view.rerender(<MovedProbe label="second" />);
  await settle();
  saveReplies.push(() => ({ ok: false, reason: "moved", workspaceId: "workspace-2" }));
  await act(async () => controller.change(addNote("b")));
  await tick(800);
  assert.deepEqual(heard, ["second:workspace-2"]);
  assert.equal(gets().length, 1, "the canvas was read once");
});

/** Revision 4 with a second page, Pricing (`p2`). */
function twoPageCanvas(revision = 4): DesignCanvas {
  return {
    ...canvas(revision, note("a")),
    pages: [
      { id: "page-1", name: "Page 1" },
      { id: "p2", name: "Pricing" },
    ],
  };
}
function startSave(state: ReturnType<typeof createInitialDesignCanvasSyncState>) {
  const started = reduceDesignCanvasSync(state, { type: "debounce_fired" });
  const save = started.effects.find((effect) => effect.type === "start_save");
  assert.ok(save, "the debounce starts a save");
  return started.state;
}
const sentDoc = (transition: ReturnType<typeof reduceDesignCanvasSync>) => {
  const save = transition.effects.find((effect) => effect.type === "start_save");
  return save && save.type === "start_save" ? save.doc : undefined;
};

test("reducer: claims the store kept over a save show at once and stay in every undo and redo step", () => {
  let state = createInitialDesignCanvasSyncState();
  state = reduceDesignCanvasSync(state, { type: "load_succeeded", doc: twoPageCanvas() }).state;
  state = reduceDesignCanvasSync(state, {
    type: "change",
    mutate: moveTo("a", 10),
    recordHistory: true,
  }).state;
  state = reduceDesignCanvasSync(startSave(state), { type: "save_succeeded", revision: 5 }).state;
  // This chat's reply makes Pricing its page and adds a note there.
  state = reduceDesignCanvasSync(state, {
    type: "announcement",
    revision: 6,
    aidenTurn: "reply-1",
  }).state;
  const replied: DesignCanvas = {
    ...twoPageCanvas(6),
    pages: [
      { id: "page-1", name: "Page 1" },
      { id: "p2", name: "Pricing", namedFor: "chat-1" },
    ],
    chatPages: { "chat-1": "p2" },
    frames: [note("a", 10), { ...note("b"), pageId: "p2" }],
  };
  state = reduceDesignCanvasSync(state, { type: "refetch_succeeded", doc: replied }).state;
  // Undoing the reply sends the old claim and mark; the store keeps its own.
  state = reduceDesignCanvasSync(state, { type: "undo" }).state;
  assert.deepEqual(state.local?.chatPages, {});
  const saved = reduceDesignCanvasSync(startSave(state), {
    type: "save_succeeded",
    revision: 7,
    storedClaims: { chatPages: { "chat-1": "p2" }, namedFor: { p2: "chat-1" } },
  });
  state = saved.state;
  assert.deepEqual(saved.effects, []);
  for (const doc of [state.server, state.local]) {
    assert.equal(doc?.revision, 7);
    assert.deepEqual(doc?.chatPages, { "chat-1": "p2" });
    assert.equal(doc?.pages[1]?.namedFor, "chat-1");
    assert.deepEqual(ids(doc ?? undefined), ["a"]);
  }

  state = reduceDesignCanvasSync(state, { type: "undo" }).state;
  assert.equal(xOf(state.local ?? undefined, "a"), 0, "the person's move undoes");
  assert.deepEqual(state.local?.chatPages, { "chat-1": "p2" }, "and the stored claim stays");
  assert.equal(state.local?.pages[1]?.namedFor, "chat-1");
  state = reduceDesignCanvasSync(state, { type: "redo" }).state;
  state = reduceDesignCanvasSync(state, { type: "redo" }).state;
  assert.deepEqual(ids(state.local ?? undefined), ["a", "b"], "the reply comes back");
  assert.deepEqual(state.local?.chatPages, { "chat-1": "p2" });
  assert.equal(state.local?.pages[1]?.namedFor, "chat-1");
});

test("reducer: kept claims reach edits made during the save only where the store changed them, and go out in the next save", () => {
  const loaded: DesignCanvas = {
    ...twoPageCanvas(),
    pages: [
      { id: "page-1", name: "Page 1" },
      { id: "p2", name: "Chat A", namedFor: "chat-a" },
    ],
    chatPages: { "chat-a": "page-1" },
  };
  const during = {
    "a rename": (doc: DesignCanvas) => renamePage(doc, "p2", "Custom"),
    "a delete": (doc: DesignCanvas) => deletePage(doc, "p2"),
  };
  for (const [name, edit] of Object.entries(during)) {
    let state = createInitialDesignCanvasSyncState();
    state = reduceDesignCanvasSync(state, { type: "load_succeeded", doc: loaded }).state;
    state = reduceDesignCanvasSync(state, {
      type: "change",
      mutate: moveTo("a", 50),
      recordHistory: true,
    }).state;
    state = startSave(state);
    state = reduceDesignCanvasSync(state, {
      type: "change",
      mutate: edit,
      recordHistory: true,
    }).state;
    state = reduceDesignCanvasSync(state, { type: "debounce_fired" }).state;
    assert.equal(state.debounceElapsedWhileSaving, true);

    // The store kept chat-a's own claim on its page.
    const saved = reduceDesignCanvasSync(state, {
      type: "save_succeeded",
      revision: 5,
      storedClaims: { chatPages: { "chat-a": "p2" }, namedFor: { p2: "chat-a" } },
    });
    const next = sentDoc(saved);
    assert.ok(next, `${name}: the newer edit saves at once`);
    assert.equal(xOf(next, "a"), 50);
    if (name === "a rename") {
      assert.deepEqual(
        next.pages[1],
        { id: "p2", name: "Custom" },
        "the rename and the mark it dropped stay",
      );
      assert.deepEqual(next.chatPages, { "chat-a": "p2" }, "the store's claim is in it");
    } else {
      assert.deepEqual(
        next.pages.map((page) => page.id),
        ["page-1"],
        "the delete stays",
      );
      assert.deepEqual(
        next.chatPages,
        { "chat-a": "page-1" },
        "a claim on the deleted page goes to the first page",
      );
    }
    assert.deepEqual(saved.state.local, next);
  }
});

test("reducer: claims kept over our own save do not hold a reply's late announcement open", () => {
  let state = createInitialDesignCanvasSyncState();
  state = reduceDesignCanvasSync(state, { type: "load_succeeded", doc: twoPageCanvas() }).state;
  state = reduceDesignCanvasSync(state, {
    type: "announcement",
    revision: 5,
    aidenTurn: "reply-1",
  }).state;
  // The fetch brings revision 6 before its announcement: still maybe reply-1's.
  state = reduceDesignCanvasSync(state, {
    type: "refetch_succeeded",
    doc: { ...twoPageCanvas(6), frames: [note("a"), note("b", 400)] },
  }).state;
  assert.ok(state.unsettled !== null);
  // A text frame grows (no step of its own) and saves; the store keeps this chat's claim.
  state = reduceDesignCanvasSync(state, {
    type: "change",
    mutate: moveTo("a", 30),
    recordHistory: false,
  }).state;
  state = reduceDesignCanvasSync(startSave(state), {
    type: "save_succeeded",
    revision: 7,
    storedClaims: { chatPages: { "chat-1": "p2" }, namedFor: {} },
  }).state;

  state = reduceDesignCanvasSync(state, {
    type: "announcement",
    revision: 6,
    aidenTurn: "reply-1",
  }).state;
  assert.equal(state.unsettled, null, "every revision that could be the reply's is known now");
  assert.equal(state.aidenRevisions.size, 0, "so nothing is kept to ask about");
  assert.equal(selectDesignCanvasView(state).canUndo, true);
  state = reduceDesignCanvasSync(state, { type: "undo" }).state;
  assert.deepEqual(ids(state.local ?? undefined), ["a"], "the reply's frame undoes");
  assert.equal(xOf(state.local ?? undefined, "a"), 30, "the frame's growth stays");
  assert.deepEqual(state.local?.chatPages, { "chat-1": "p2" }, "and so does the stored claim");
});

test("reducer: a closing canvas carries the claims a save kept into its last save, then finishes", () => {
  let state = createInitialDesignCanvasSyncState();
  state = reduceDesignCanvasSync(state, { type: "load_succeeded", doc: twoPageCanvas() }).state;
  state = reduceDesignCanvasSync(state, {
    type: "change",
    mutate: moveTo("a", 10),
    recordHistory: true,
  }).state;
  state = startSave(state);
  state = reduceDesignCanvasSync(state, {
    type: "change",
    mutate: addNote("b"),
    recordHistory: true,
  }).state;
  state = reduceDesignCanvasSync(state, { type: "dispose" }).state;
  assert.equal(state.lifecycle, "closing");

  const first = reduceDesignCanvasSync(state, {
    type: "save_succeeded",
    revision: 5,
    storedClaims: { chatPages: { "chat-1": "p2" }, namedFor: {} },
  });
  const last = sentDoc(first);
  assert.ok(last, "the newer edit saves at once");
  assert.deepEqual(ids(last), ["a", "b"]);
  assert.deepEqual(last.chatPages, { "chat-1": "p2" });

  const done = reduceDesignCanvasSync(first.state, { type: "save_succeeded", revision: 6 });
  assert.equal(done.state.lifecycle, "disposed");
  assert.deepEqual(effectTypes(done), ["finish"]);
  assert.deepEqual(selectDesignCanvasGuard(done.state), { dirty: false, saving: false });
});

test("a save answer that names only the stored page marks still shows them, keeping the claims as sent", async () => {
  stored = { ...twoPageCanvas(), chatPages: { "chat-1": "p2" } };
  await mount();
  saveReplies.push((doc, base) => {
    stored = {
      ...doc,
      revision: base + 1,
      pages: [doc.pages[0]!, { ...doc.pages[1]!, namedFor: "chat-1" }],
    };
    return { ok: true, revision: stored.revision, namedFor: { p2: "chat-1" } };
  });
  await act(async () => controller.change(moveTo("a", 20)));
  await tick(800);
  assert.equal(controller.doc?.pages[1]?.namedFor, "chat-1");
  assert.deepEqual(controller.doc?.chatPages, { "chat-1": "p2" });
});

// ── 3c (S89): one undo step per edge drag ──

test("an edge drag whose first change rounds to the same viewport is still one undo step", () => {
  const app: DesignFrame = {
    id: "app",
    kind: "app",
    title: "Pricing",
    pageId: "page-1",
    x: 0,
    y: 0,
    w: 320,
    h: 236,
    createdBy: "person",
    appRoot: ".",
    route: "/pricing",
    viewport: { width: 1280, height: 800 },
    scale: 0.25,
  };
  const modes = new Map([["app", "right" as const]]);
  const gesture = { current: false };
  let state = reduceDesignCanvasSync(createInitialDesignCanvasSyncState(), {
    type: "load_succeeded",
    doc: canvas(3, note("before"), app),
  }).state;
  const edit = (mutate: (doc: DesignCanvas) => DesignCanvas, record: boolean) => {
    state = reduceDesignCanvasSync(state, { type: "change", mutate, recordHistory: record }).state;
  };
  const drag = (width: number, resizing: boolean) => {
    const edits = [
      {
        type: "dimensions" as const,
        id: "app",
        dimensions: { width, height: 236 },
        resizing,
        setAttributes: true,
      },
    ];
    const step = gestureEdit(gesture, edits, (doc) => applyNodeChanges(doc, edits, modes));
    edit(step.mutate, step.record);
  };
  const widthNow = () => state.local!.frames.find((frame) => frame.id === "app")!.viewport!.width;
  // An earlier step of the person's own, which the drag's undo must not take instead.
  edit(moveTo("before", 500), true);
  // 320.1 at scale 0.25 rounds back to 1280: a change that changes nothing.
  drag(320.1, true);
  drag(250, true);
  drag(250, false);
  assert.equal(widthNow(), 1000);
  state = reduceDesignCanvasSync(state, { type: "undo" }).state;
  assert.equal(widthNow(), 1280, "one undo puts the drag back");
  assert.equal(
    state.local!.frames.find((frame) => frame.id === "before")!.x,
    500,
    "and leaves the earlier step",
  );
  assert.equal(gesture.current, false, "the gesture ended");
});

// 5c (S330): the redo signal. Adopt's step, made in main, takes direction
// frames off; ⌘Z brings them back and ⇧⌘Z takes them off again, and only the
// save after that redo names their routes in `redoneRoutes`.
const directionFrame = (id: string, route: string, x = 700): DesignFrame => ({
  id,
  kind: "app",
  title: route,
  appRoot: ".",
  route,
  viewport: { width: 1280, height: 800 },
  scale: 0.5,
  x,
  y: 400,
  w: 640,
  h: 436,
  pageId: "page-1",
  createdBy: "aiden",
});
const V2 = appRouteKey(".", "/pricing-v2");
type SaveOptions =
  | { undone?: string[]; undoneRoutes?: string[]; redoneRoutes?: string[]; undoneCards?: string[] }
  | undefined;
const saveOptionsOf = (index: number) => saves()[index]!.args[3] as SaveOptions;
const withoutFrame =
  (id: string) =>
  (doc: DesignCanvas): DesignCanvas => ({
    ...doc,
    frames: doc.frames.filter((frame) => frame.id !== id),
  });

/** Mounts on a canvas holding /pricing-v2, then main's person step `adopt:5` takes it off, as Adopt does. */
async function mountAfterAdoptStep() {
  stored = canvas(4, note("a"), directionFrame("v2", "/pricing-v2"));
  const view = await mount();
  stored = canvas(5, note("a"));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 5,
      step: "adopt:5",
    }),
  );
  await settle();
  assert.deepEqual(ids(controller.doc), ["a"], "the step took the direction off");
  return view;
}

test("5c: undo of a step that took an app frame off, then redo, sends the route key in redoneRoutes once", async () => {
  await mountAfterAdoptStep();
  await act(async () => controller.undo());
  await tick(800);
  assert.deepEqual(ids(controller.doc), ["a", "v2"]);
  assert.equal(
    saveOptionsOf(0)?.redoneRoutes,
    undefined,
    "an undo that brings a frame back names nothing",
  );

  await act(async () => controller.redo());
  await tick(800);
  assert.deepEqual(saveOptionsOf(1)?.redoneRoutes, [V2], "the redo took the route off");
  assert.equal(saveOptionsOf(1)?.undoneRoutes, undefined);

  await act(async () => controller.change(moveTo("a", 30)));
  await tick(800);
  assert.equal(saveOptionsOf(2)?.redoneRoutes, undefined, "a landed save forgets the keys it sent");
});

test("5c: removing that frame by hand after an undo sends no redoneRoutes", async () => {
  await mountAfterAdoptStep();
  await act(async () => controller.undo());
  await act(async () => controller.change(withoutFrame("v2")));
  await tick(800);
  assert.equal(saveOptionsOf(0)?.redoneRoutes, undefined, "the person's own removal is not a redo");
  assert.equal(saveOptionsOf(0)?.undoneRoutes, undefined);
});

test("5c: a redone key that is shown again before the next save is forgotten", async () => {
  await mountAfterAdoptStep();
  await act(async () => controller.undo());
  await tick(800);
  await act(async () => controller.redo());
  await act(async () => controller.undo());
  await tick(800);
  assert.deepEqual(ids(controller.doc), ["a", "v2"]);
  assert.equal(saveOptionsOf(1)?.redoneRoutes, undefined, "an undo showed the route again");

  // Another window shows the route again (a frame of its own) while the redo waits to save.
  await act(async () => controller.redo());
  saveReplies.push(() => ({
    ok: false,
    reason: "conflict",
    doc: canvas(stored.revision + 1, note("a"), directionFrame("theirs", "/pricing-v2", 2000)),
  }));
  await tick(800);
  assert.deepEqual(saveOptionsOf(2)?.redoneRoutes, [V2], "the first try names the redo");
  assert.ok(ids(controller.doc).includes("theirs"));
  assert.equal(
    saveOptionsOf(3)?.redoneRoutes,
    undefined,
    "the replay after the conflict shows the route, so it is no longer a redo's",
  );
});

test("5c: a save that fails keeps redoneRoutes for the retry; one that lands forgets the keys it sent", async () => {
  await mountAfterAdoptStep();
  await act(async () => controller.undo());
  await tick(800);
  saveReplies.push(() => {
    throw new Error("offline");
  });
  await act(async () => controller.redo());
  await tick(800);
  assert.equal(controller.status, "error");
  assert.deepEqual(saveOptionsOf(1)?.redoneRoutes, [V2]);

  await act(async () => controller.change(moveTo("a", 10)));
  await tick(800);
  assert.deepEqual(saveOptionsOf(2)?.redoneRoutes, [V2], "the retry still names the redo");
  await act(async () => controller.change(moveTo("a", 20)));
  await tick(800);
  assert.equal(saveOptionsOf(3)?.redoneRoutes, undefined);
});

test("5c: a document change alone never adds to redoneRoutes, recorded or not", async () => {
  stored = canvas(
    4,
    note("a"),
    directionFrame("v2", "/pricing-v2"),
    directionFrame("v3", "/pricing-v3", 1400),
  );
  await mount();
  await act(async () => controller.change(withoutFrame("v2")));
  await act(async () => controller.change(withoutFrame("v3"), { record: false }));
  await tick(800);
  assert.deepEqual(ids(controller.doc), ["a"]);
  assert.equal(saveOptionsOf(0)?.redoneRoutes, undefined);
});

/** A reducer state where a redo has taken /pricing-v2 off and is not yet saved. */
function redoneState() {
  let state = createInitialDesignCanvasSyncState();
  state = reduceDesignCanvasSync(state, {
    type: "load_succeeded",
    doc: canvas(4, note("a"), directionFrame("v2", "/pricing-v2")),
  }).state;
  state = reduceDesignCanvasSync(state, {
    type: "change",
    mutate: withoutFrame("v2"),
    recordHistory: true,
  }).state;
  state = reduceDesignCanvasSync(state, { type: "undo" }).state;
  state = reduceDesignCanvasSync(state, { type: "redo" }).state;
  assert.deepEqual([...state.redonePages], [V2]);
  return state;
}

test("5c reducer: a conflict, a move and a refetch prune redonePages the way they prune undoneRoutes", () => {
  // Conflict: a stored canvas showing the route again forgets it; one that doesn't keeps it.
  const saving = reduceDesignCanvasSync(redoneState(), { type: "debounce_fired" });
  const started = saving.effects.find((effect) => effect.type === "start_save");
  assert.ok(started && started.type === "start_save");
  assert.deepEqual(started.redone, [V2], "the start_save effect carries the redo");
  const shownAgain = reduceDesignCanvasSync(saving.state, {
    type: "save_conflicted",
    doc: canvas(5, note("a"), directionFrame("o", "/pricing-v2", 2000)),
  });
  assert.deepEqual([...shownAgain.state.redonePages], []);
  const notShown = reduceDesignCanvasSync(saving.state, {
    type: "save_conflicted",
    doc: canvas(5, note("a"), note("c", 900)),
  });
  assert.deepEqual([...notShown.state.redonePages], [V2]);
  const retry = notShown.effects.find((effect) => effect.type === "start_save");
  assert.ok(retry && retry.type === "start_save");
  assert.deepEqual(retry.redone, [V2], "the replay still names the redo");

  // Moved: everything is dropped.
  assert.deepEqual(
    [
      ...reduceDesignCanvasSync(saving.state, { type: "save_moved", workspaceId: "ws-2" }).state
        .redonePages,
    ],
    [],
  );

  // Refetch and load: a canvas showing the route forgets it.
  const idle = { ...createInitialDesignCanvasSyncState(), redonePages: new Set([V2]) };
  const loaded = reduceDesignCanvasSync(idle, {
    type: "load_succeeded",
    doc: canvas(4, directionFrame("v2", "/pricing-v2")),
  }).state;
  assert.deepEqual([...loaded.redonePages], []);
  const kept = reduceDesignCanvasSync(idle, {
    type: "load_succeeded",
    doc: canvas(4, note("a")),
  }).state;
  assert.deepEqual([...kept.redonePages], [V2]);
  const refetched = reduceDesignCanvasSync(kept, {
    type: "refetch_succeeded",
    doc: canvas(6, note("a"), directionFrame("back", "/pricing-v2")),
  }).state;
  assert.deepEqual([...refetched.redonePages], []);
  const refetchedOff = reduceDesignCanvasSync(kept, {
    type: "refetch_succeeded",
    doc: canvas(6, note("a"), note("z")),
  }).state;
  assert.deepEqual([...refetchedOff.redonePages], [V2]);

  // A landed save forgets only the keys it sent.
  const landed = reduceDesignCanvasSync(notShown.state, {
    type: "save_succeeded",
    revision: 6,
  }).state;
  assert.deepEqual([...landed.redonePages], []);
});

// 5c (S353): the person-step entry map behind the Adopt toast's Undo.
test("5c: stepEntry is the entry person:adopt:5 pushed, and undoIfTop undoes it once", async () => {
  await mountAfterAdoptStep();
  const entry = controller.stepEntry("adopt:5");
  assert.ok(entry, "the step's entry is known");
  assert.equal(controller.historyTop, entry, "and it is the history's top");
  assert.equal(controller.stepEntry("adopt:4"), null, "another step has none");

  let answer = false;
  await act(async () => {
    answer = controller.undoIfTop(entry);
  });
  assert.equal(answer, true);
  assert.deepEqual(ids(controller.doc), ["a", "v2"], "the step was undone");
  await act(async () => {
    answer = controller.undoIfTop(entry);
  });
  assert.equal(answer, false, "a second press finds the entry gone");
  assert.deepEqual(ids(controller.doc), ["a", "v2"]);
  assert.equal(controller.canRedo, true, "and changed nothing");
  assert.equal(controller.stepEntry("adopt:5"), null);
});

test("5c: after a local edit undoIfTop answers false and changes nothing", async () => {
  await mountAfterAdoptStep();
  const entry = controller.stepEntry("adopt:5")!;
  await act(async () => controller.change(moveTo("a", 40)));
  assert.notEqual(controller.historyTop, entry);
  let answer = true;
  await act(async () => {
    answer = controller.undoIfTop(entry);
  });
  assert.equal(answer, false);
  assert.equal(xOf(controller.doc, "a"), 40, "the person's edit stays");
  assert.deepEqual(ids(controller.doc), ["a"]);
  assert.equal(
    controller.stepEntry("adopt:5"),
    entry,
    "the step's entry is still in the history, just not on top",
  );
});

test("5c: an edit without a step of its own keeps the step's entry on top", async () => {
  await mountAfterAdoptStep();
  await act(async () => controller.change(moveTo("a", 40), { record: false }));
  const entry = controller.stepEntry("adopt:5");
  assert.ok(entry);
  assert.equal(controller.historyTop, entry);
  let answer = false;
  await act(async () => {
    answer = controller.undoIfTop(entry);
  });
  assert.equal(answer, true);
  assert.deepEqual(ids(controller.doc), ["a", "v2"]);
  assert.equal(xOf(controller.doc, "a"), 40, "the unrecorded edit is kept");
});

test("5c: after a refetch that carried the history over, undoIfTop answers false and changes nothing", async () => {
  await mountAfterAdoptStep();
  const entry = controller.stepEntry("adopt:5")!;
  // Another chat's change is carried into every kept step: new objects.
  stored = canvas(6, note("a"), note("b-1", 400));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-b",
      revision: 6,
      aidenTurn: "reply-b",
    }),
  );
  await settle();
  assert.deepEqual(ids(controller.doc), ["a", "b-1"]);
  assert.equal(controller.canUndo, true, "the step itself is still undoable with ⌘Z");
  assert.notEqual(controller.historyTop, entry);
  let answer = true;
  await act(async () => {
    answer = controller.undoIfTop(entry);
  });
  assert.equal(answer, false);
  assert.deepEqual(ids(controller.doc), ["a", "b-1"]);
  assert.equal(controller.stepEntry("adopt:5"), null);
});

test("5c: in a new session undoIfTop answers false for the old session's entry", async () => {
  const view = await mountAfterAdoptStep();
  const entry = controller.stepEntry("adopt:5")!;
  // A → B → A on one mount: the canvas comes back with a fresh session and history.
  view.rerender(<Probe chatId="chat-2" />);
  await settle();
  view.rerender(<Probe chatId="chat-1" />);
  await settle();
  assert.equal(controller.stepEntry("adopt:5"), null, "a fresh history holds no step");
  let answer = true;
  await act(async () => {
    answer = controller.undoIfTop(entry);
  });
  assert.equal(answer, false);
  assert.deepEqual(ids(controller.doc), ["a"]);
});

test("5c: a person step fetched before its announcement gets its entry when the announcement arrives", async () => {
  stored = canvas(
    4,
    note("a"),
    directionFrame("v2", "/pricing-v2"),
    directionFrame("v3", "/pricing-v3", 1400),
  );
  await mount();
  // Main's step made revisions 5 and 6; the fetch for 5's announcement already reads 6.
  stored = canvas(6, note("a"));
  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 5,
      step: "adopt:6",
    }),
  );
  await settle();
  assert.deepEqual(ids(controller.doc), ["a"]);
  assert.equal(controller.stepEntry("adopt:6"), null, "whose revision 6 was isn't known yet");

  await act(async () =>
    emitBotTestNotification("designCanvas:updated", {
      workspaceId: "workspace-1",
      chatId: "chat-1",
      revision: 6,
      step: "adopt:6",
    }),
  );
  await settle();
  const entry = controller.stepEntry("adopt:6");
  assert.ok(entry, "the rebuilt history names the step's entry");
  assert.equal(controller.historyTop, entry);
  let answer = false;
  await act(async () => {
    answer = controller.undoIfTop(entry);
  });
  assert.equal(answer, true);
  assert.deepEqual(
    ids(controller.doc),
    ["a", "v2", "v3"],
    "both of the step's revisions undo together",
  );
});

test("6a (M7, n-B): undoing a component card placement sends undoneCards; redoing removal clears it so removal records", async () => {
  const { componentCardKey } = await import("../shared/design-canvas/component-frame");
  const card: DesignFrame = {
    id: "c1",
    kind: "component",
    title: "Primary",
    x: 0,
    y: 0,
    w: 160,
    h: 126,
    appRoot: ".",
    componentFile: "src/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 320, height: 180 },
    scale: 0.5,
    pageId: "page-1",
    createdBy: "person",
  };
  stored = canvas(1);
  await mount();
  // Add card then undo -> save includes undoneCards
  await act(async () => {
    controller.change((doc) => ({ ...doc, frames: [...doc.frames, card] }));
  });
  await tick(800);
  const afterAddCount = saves().length;
  await act(async () => {
    controller.undo();
  });
  await tick(800);
  assert.equal(saves().length, afterAddCount + 1);
  assert.deepEqual(saveOptionsOf(saves().length - 1)?.undoneCards, [
    componentCardKey(".", "src/Button.canvas.tsx", "Primary"),
  ]);

  // Redo adds it back, then person deletes it -> save has NO undoneCards so store records removal
  await act(async () => {
    controller.redo();
  });
  await tick(800);
  await act(async () => {
    controller.change((doc) => ({ ...doc, frames: [] }));
  });
  await tick(800);
  assert.equal(saveOptionsOf(saves().length - 1)?.undoneCards, undefined);
});

test("reducer: save_refused keeps close guard dirty without retrying, blocks background refetch clobber, and clears on undo + save", () => {
  const initial = canvas(1, note("a"));
  let state = createInitialDesignCanvasSyncState();
  state = reduceDesignCanvasSync(state, { type: "load_succeeded", doc: initial }).state;
  state = reduceDesignCanvasSync(state, {
    type: "change",
    mutate: addNote("too-big"),
    recordHistory: true,
  }).state;
  state = reduceDesignCanvasSync(state, { type: "debounce_fired" }).state;
  assert.equal(state.savePhase.kind, "saving");

  const refused = reduceDesignCanvasSync(state, { type: "save_refused" });
  state = refused.state;
  assert.deepEqual(refused.effects, [], "refusal does not loop retries");
  assert.equal(state.unsent.length, 0, "refused batch is not re-queued");
  assert.equal(state.failed, true);
  assert.equal(selectDesignCanvasView(state).status, "error");
  assert.equal(selectDesignCanvasView(state).saveError, "refused");
  assert.deepEqual(selectDesignCanvasGuard(state), { dirty: true, saving: false });
  assert.equal(isDesignCanvasFlushComplete(state), false);

  // Remote update while failed does not trigger a refetch or clobber unpersisted local edits.
  const remoteUpdated = reduceDesignCanvasSync(state, { type: "announcement", revision: 2 });
  state = remoteUpdated.state;
  assert.deepEqual(remoteUpdated.effects, []);
  const staleRefetch = reduceDesignCanvasSync(state, {
    type: "refetch_succeeded",
    doc: canvas(2, note("a"), note("other")),
  });
  state = staleRefetch.state;
  assert.deepEqual(ids(state.local!), ["a", "too-big"], "local unpersisted canvas is preserved");

  // Undoing the oversized edit and saving recovers cleanly and clears the dirty guard.
  state = reduceDesignCanvasSync(state, { type: "undo" }).state;
  state = reduceDesignCanvasSync(state, { type: "debounce_fired" }).state;
  state = reduceDesignCanvasSync(state, { type: "save_succeeded", revision: 2 }).state;
  assert.equal(state.failed, false);
  assert.equal(selectDesignCanvasView(state).status, "ready");
  assert.equal(selectDesignCanvasView(state).saveError, null);
  assert.deepEqual(selectDesignCanvasGuard(state), { dirty: false, saving: false });
});

test("reducer: discard_local recovers from save_refused when canUndo is false and triggers refetch for announced revisions", () => {
  const initial = canvas(1, note("a"));
  let state = createInitialDesignCanvasSyncState();
  state = reduceDesignCanvasSync(state, { type: "load_succeeded", doc: initial }).state;
  state = reduceDesignCanvasSync(state, {
    type: "change",
    mutate: addNote("unrecorded-too-big"),
    recordHistory: false,
  }).state;
  state = reduceDesignCanvasSync(state, { type: "debounce_fired" }).state;
  state = reduceDesignCanvasSync(state, { type: "save_refused" }).state;
  assert.equal(selectDesignCanvasView(state).canUndo, false);
  assert.equal(selectDesignCanvasView(state).saveError, "refused");
  state = reduceDesignCanvasSync(state, { type: "announcement", revision: 3 }).state;

  const discarded = reduceDesignCanvasSync(state, { type: "discard_local" });
  state = discarded.state;
  assert.deepEqual(discarded.effects, [{ type: "refetch" }]);
  assert.deepEqual(ids(state.local!), ["a"]);
  assert.equal(state.failed, false);
  assert.equal(selectDesignCanvasView(state).status, "ready");
  assert.equal(selectDesignCanvasView(state).saveError, null);
  assert.deepEqual(selectDesignCanvasGuard(state), { dirty: false, saving: false });
});

test("reducer: save_refused during closing and dispose after save_refused keep the close guard dirty", () => {
  const initial = canvas(1, note("a"));
  // Case 1: save_refused arrives while closing (in-flight close save refused).
  let s1 = createInitialDesignCanvasSyncState();
  s1 = reduceDesignCanvasSync(s1, { type: "load_succeeded", doc: initial }).state;
  s1 = reduceDesignCanvasSync(s1, {
    type: "change",
    mutate: addNote("huge"),
    recordHistory: true,
  }).state;
  s1 = reduceDesignCanvasSync(s1, { type: "dispose" }).state;
  assert.equal(s1.lifecycle, "closing");
  assert.equal(s1.savePhase.kind, "saving");
  const refusedWhileClosing = reduceDesignCanvasSync(s1, { type: "save_refused" });
  assert.equal(refusedWhileClosing.state.lifecycle, "closing");
  assert.deepEqual(refusedWhileClosing.effects, []);
  assert.deepEqual(selectDesignCanvasGuard(refusedWhileClosing.state), {
    dirty: true,
    saving: false,
  });

  // Case 2: dispose arrives after save_refused already settled while open.
  let s2 = createInitialDesignCanvasSyncState();
  s2 = reduceDesignCanvasSync(s2, { type: "load_succeeded", doc: initial }).state;
  s2 = reduceDesignCanvasSync(s2, {
    type: "change",
    mutate: addNote("huge"),
    recordHistory: true,
  }).state;
  s2 = reduceDesignCanvasSync(s2, { type: "debounce_fired" }).state;
  s2 = reduceDesignCanvasSync(s2, { type: "save_refused" }).state;
  const disposedAfterRefusal = reduceDesignCanvasSync(s2, { type: "dispose" });
  assert.equal(disposedAfterRefusal.state.lifecycle, "closing");
  assert.deepEqual(disposedAfterRefusal.effects, [{ type: "unsubscribe" }]);
  assert.deepEqual(selectDesignCanvasGuard(disposedAfterRefusal.state), {
    dirty: true,
    saving: false,
  });
});

test("unmounting a refused canvas keeps the close guard dirty, remounting restores recovery state, and discarding clears the guard", async () => {
  const dataset = document.documentElement.dataset;
  const designDirty = () => (dataset.aidenDirtySources ?? "").split(" ").includes("design");
  saveReplies.push(() => ({ ok: false, reason: "invalid", issues: ["too big"] }));
  const first = await mount();
  await act(async () => controller.change(addNote("oversized")));
  await tick(DESIGN_CANVAS_SAVE_DELAY_MS);
  assert.equal(controller.status, "error");
  assert.equal(controller.saveError, "refused");
  assert.equal(designDirty(), true);

  // Switching away unmounts the canvas while keeping the close guard dirty.
  first.unmount();
  await settle();
  assert.equal(designDirty(), true, "unmounted refused canvas remains guarded");

  // Reopening the same canvas restores the refused edits, undo history, and recovery state.
  const second = await mount();
  assert.equal(controller.status, "error");
  assert.equal(controller.saveError, "refused");
  assert.equal(controller.canUndo, true);
  assert.deepEqual(ids(controller.doc), ["a", "oversized"]);
  assert.equal(designDirty(), true);

  // Discarding restores the stored document and clears the close guard with no orphaned entry.
  await act(async () => controller.discard());
  await settle();
  assert.equal(controller.status, "ready");
  assert.equal(controller.saveError, null);
  assert.deepEqual(ids(controller.doc), ["a"]);
  assert.equal(designDirty(), false, "no orphaned close guard lingers after recovery");
  assert.equal(dataset.aidenDirty, "0");
  assert.equal(
    calls.some(
      (call) => call.channel === "designCanvas:clearRefused" && call.args[0] === "workspace-1",
    ),
    true,
    "discard notifies main to release the workspace refusal lock",
  );
  second.unmount();
});

test("refused canvas is workspace-scoped across chats, and explicit workspace discard clears data and close guard", async () => {
  const dataset = document.documentElement.dataset;
  const designDirty = () => (dataset.aidenDirtySources ?? "").split(" ").includes("design");
  saveReplies.push(() => ({ ok: false, reason: "invalid", issues: ["too large"] }));

  // Chat 1 hits save_refused and unmounts (e.g. deleted or switched away).
  const first = await mount("chat-1");
  await act(async () => controller.change(addNote("oversized")));
  await tick(DESIGN_CANVAS_SAVE_DELAY_MS);
  assert.equal(controller.saveError, "refused");
  assert.equal(hasRefusedDesignCanvas("workspace-1"), true);
  assert.equal(designDirty(), true);

  first.unmount();
  await settle();
  assert.equal(hasRefusedDesignCanvas("workspace-1"), true);
  assert.equal(designDirty(), true);

  // Another chat in the same workspace adopts the refused edits and keeps recovery reachable.
  const second = await mount("chat-2");
  assert.equal(controller.saveError, "refused");
  assert.equal(controller.canUndo, true);
  assert.deepEqual(ids(controller.doc), ["a", "oversized"]);
  assert.equal(hasRefusedDesignCanvas("workspace-1"), true);
  assert.equal(designDirty(), true);

  // Explicit workspace discard while closed (e.g. removing the workspace or deleting a hidden No-workspace chat)
  // drops the stashed refused document and clears the close guard.
  second.unmount();
  await settle();
  assert.equal(hasRefusedDesignCanvas("workspace-1"), true);
  assert.equal(designDirty(), true);

  discardRefusedDesignCanvas("workspace-1");
  assert.equal(hasRefusedDesignCanvas("workspace-1"), false);
  assert.equal(designDirty(), false);
  assert.equal(dataset.aidenDirty, "0");

  // Reopening after explicit discard loads fresh from the server instead of restoring discarded edits.
  const third = await mount("chat-3");
  assert.equal(controller.status, "ready");
  assert.equal(controller.saveError, null);
  assert.deepEqual(ids(controller.doc), ["a"]);
  assert.equal(designDirty(), false);

  // Explicit workspace discard while still mounted also clears data & guard without re-stashing on unmount.
  saveReplies.push(() => ({ ok: false, reason: "invalid", issues: ["too large"] }));
  await act(async () => controller.change(addNote("oversized-2")));
  await tick(DESIGN_CANVAS_SAVE_DELAY_MS);
  assert.equal(controller.saveError, "refused");
  assert.equal(hasRefusedDesignCanvas("workspace-1"), true);
  assert.equal(designDirty(), true);

  discardRefusedDesignCanvas("workspace-1");
  assert.equal(hasRefusedDesignCanvas("workspace-1"), false);
  assert.equal(designDirty(), false);
  third.unmount();
  await settle();
  assert.equal(hasRefusedDesignCanvas("workspace-1"), false);
  assert.equal(designDirty(), false);
});

test("replacing window.aidenAPI.ipc releases stale closed refused sessions instead of leaking across bridge resets", async () => {
  const dataset = document.documentElement.dataset;
  const designDirty = () => (dataset.aidenDirtySources ?? "").split(" ").includes("design");
  saveReplies.push(() => ({ ok: false, reason: "invalid", issues: ["too large"] }));

  const first = await mount("chat-1");
  await act(async () => controller.change(addNote("oversized")));
  await tick(DESIGN_CANVAS_SAVE_DELAY_MS);
  assert.equal(controller.saveError, "refused");
  first.unmount();
  await settle();
  assert.equal(hasRefusedDesignCanvas("workspace-1"), true);
  assert.equal(designDirty(), true);

  // Reinstall a fresh IPC bridge (as a subsequent test does) without calling resetClosedRefusedCanvasesForTests().
  const freshDoc = canvas(1, note("fresh"));
  installBotTestIpc({
    "designCanvas:get": () => freshDoc,
    "designCanvas:save": () => ({ ok: true, revision: 2 }),
  });

  const next = await mount("chat-1");
  assert.equal(controller.status, "ready");
  assert.equal(controller.saveError, null);
  assert.deepEqual(ids(controller.doc), ["fresh"]);
  assert.equal(hasRefusedDesignCanvas("workspace-1"), false);
  assert.equal(designDirty(), false);
  next.unmount();
});
