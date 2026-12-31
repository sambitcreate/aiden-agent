// One-click "Implement & open PR" handoff chips (H8): gathers frame metadata,
// Ready for Dev status & staleness, DESIGN.md styles-frame presence, and
// unresolved comments into the composer without auto-sending.

// Installs happy-dom and the fake IPC bridge; must stay the first import.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, beforeEach, mock, test } from "node:test";

import { toast } from "../components/ui";
import {
  designChipDetail,
  designElementsBlock,
  type DesignChip,
  type DesignHandoffChip,
} from "../shared/design-canvas/element-chips";
import { createReadyForDev } from "../shared/design-canvas/ready-for-dev";
import {
  DESIGN_FIRST_PAGE_ID,
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignComment,
  type DesignFrame,
} from "../shared/design-canvas/schema";
import {
  addDesignElementChip,
  clearDesignElementChips,
  peekDesignElementChips,
} from "./element-chip-store";
import { addHandoffChip } from "./handoff-chips";

let nextChat = 0;
let chatId = "";
let said: string[] = [];
let toasts: string[] = [];
const announce = (text: string) => said.push(text);

beforeEach(() => {
  chatId = `handoff-chat-${(nextChat += 1)}`;
  said = [];
  toasts = [];
  mock.method(toast, "info", (message: string) => {
    toasts.push(message);
    return 0;
  });
});

afterEach(() => {
  clearDesignElementChips(chatId);
  mock.restoreAll();
});

function app(id: string, route: string, extra: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "app",
    title: "Pricing",
    pageId: DESIGN_FIRST_PAGE_ID,
    x: 0,
    y: 0,
    w: 320,
    h: 236,
    createdBy: "aiden",
    appRoot: "web",
    route,
    viewport: { width: 1280, height: 800 },
    scale: 0.25,
    ...extra,
  };
}

function componentCard(id: string, extra: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "component",
    title: "Primary Button",
    pageId: DESIGN_FIRST_PAGE_ID,
    x: 0,
    y: 0,
    w: 400,
    h: 276,
    createdBy: "person",
    appRoot: "web",
    componentFile: "src/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 400, height: 240 },
    scale: 1,
    ...extra,
  };
}

function file(id: string, extra: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "file",
    title: "Landing",
    pageId: DESIGN_FIRST_PAGE_ID,
    x: 0,
    y: 0,
    w: 640,
    h: 480,
    createdBy: "person",
    path: "design/landing.html",
    designWidth: 1280,
    dark: true,
    ...extra,
  };
}

function comment(
  id: string,
  frameId: string,
  state: DesignComment["state"],
  createdAt: string,
  note: string,
  ownerChatId: string = chatId,
): DesignComment {
  return {
    id,
    pageId: DESIGN_FIRST_PAGE_ID,
    frameId,
    chatId: ownerChatId,
    x: 0.5,
    y: 0.5,
    note,
    state,
    anchorState: "anchored",
    createdAt,
  };
}

const chips = () => peekDesignElementChips(chatId)?.chips ?? [];

test("addHandoffChip builds app, component, and file chips with ready status, DESIGN.md flag, and unresolved comments", () => {
  const baseApp = app("a1", "/pricing");
  const stampedApp = app("a1", "/pricing", {
    readyForDev: createReadyForDev(baseApp, "person", new Date("2026-12-04T12:00:00.000Z")),
  });
  const styles: DesignFrame = {
    id: "s1",
    kind: "styles",
    title: "Styles",
    pageId: DESIGN_FIRST_PAGE_ID,
    x: 0,
    y: 0,
    w: 480,
    h: 360,
    createdBy: "aiden",
    appRoot: "web",
  };
  const doc: DesignCanvas = {
    ...emptyDesignCanvas(),
    frames: [stampedApp, styles, componentCard("c1"), file("f1")],
    comments: [
      comment("cm-old", "a1", "open", "2026-12-04T10:00:00.000Z", "Older open note"),
      comment("cm-new", "a1", "sent", "2026-12-04T11:00:00.000Z", "Newer sent note"),
      comment("cm-done", "a1", "resolved", "2026-12-04T11:30:00.000Z", "Resolved note"),
    ],
  };

  assert.equal(
    addHandoffChip({
      chatId,
      workspaceId: "ws",
      doc,
      frameId: "a1",
      lastSavedAtMs: Date.parse("2026-12-04T12:05:00.000Z"),
      announce,
    }),
    "added",
  );
  const first = chips()[0] as DesignHandoffChip;
  assert.equal(first.kind, "handoff");
  assert.equal(first.frameKind, "app");
  assert.equal(first.route, "/pricing");
  assert.equal(first.hasStylesFrame, true);
  assert.equal(first.readyState, "stale");
  assert.deepEqual(first.staleReasons, ["code-saved", "open-comments"]);
  assert.deepEqual(
    first.comments?.map((entry) => [entry.commentId, entry.state, entry.note]),
    [
      ["cm-new", "sent", "Newer sent note"],
      ["cm-old", "open", "Older open note"],
    ],
  );

  assert.equal(
    addHandoffChip({ chatId, workspaceId: "ws", doc, frameId: "c1", announce }),
    "added",
  );
  const second = chips()[1] as DesignHandoffChip;
  assert.equal(second.frameKind, "component");
  assert.equal(second.componentFile, "src/Button.canvas.tsx");
  assert.equal(second.exportName, "Primary");
  assert.equal(second.readyState, "draft");
  assert.equal(second.hasStylesFrame, true);

  assert.equal(
    addHandoffChip({ chatId, workspaceId: "ws", doc, frameId: "f1", announce }),
    "added",
  );
  const third = chips()[2] as DesignHandoffChip;
  assert.equal(third.frameKind, "file");
  assert.equal(third.file, "design/landing.html");
  assert.equal(third.designWidth, 1280);
  assert.equal(third.look, "dark");
  assert.equal(third.hasStylesFrame, undefined);
});

test("re-clicking Implement & open PR refreshes the same frame's chip in place, even at the 8-chip cap", () => {
  const baseApp = app("a1", "/pricing");
  const docDraft: DesignCanvas = { ...emptyDesignCanvas(), frames: [baseApp, app("a2", "/about")] };
  assert.equal(
    addHandoffChip({ chatId, workspaceId: "ws", doc: docDraft, frameId: "a1", announce }),
    "added",
  );
  assert.equal((chips()[0] as DesignHandoffChip).readyState, "draft");

  for (let index = chips().length; index < 8; index += 1) {
    const elem: DesignChip = {
      kind: "element",
      id: `e-${index}`,
      frameId: "a1",
      frameTitle: "Pricing",
      frameKind: "app",
      route: "/pricing",
      look: "light",
      owners: [],
      selector: `#el-${index}`,
      tag: "div",
      text: "",
    };
    addDesignElementChip(chatId, "ws", elem);
  }
  assert.equal(chips().length, 8);

  // New frame at cap is refused with full toast.
  assert.equal(
    addHandoffChip({ chatId, workspaceId: "ws", doc: docDraft, frameId: "a2", announce }),
    "full",
  );
  assert.equal(toasts.length, 1);

  // Same frame at cap replaces in place with fresh Ready state.
  const docReady: DesignCanvas = {
    ...emptyDesignCanvas(),
    frames: [app("a1", "/pricing", { readyForDev: createReadyForDev(baseApp, "person") })],
  };
  assert.equal(
    addHandoffChip({ chatId, workspaceId: "ws", doc: docReady, frameId: "a1", announce }),
    "replaced",
  );
  assert.equal(chips().length, 8);
  assert.equal((chips()[0] as DesignHandoffChip).readyState, "ready");
});

test("addHandoffChip refuses ineligible frames, preserves true unresolved count past 10, and never splits surrogate pairs", () => {
  const note: DesignFrame = {
    id: "n1",
    kind: "note",
    title: "Note",
    text: "hi",
    pageId: DESIGN_FIRST_PAGE_ID,
    x: 0,
    y: 0,
    w: 200,
    h: 100,
    createdBy: "person",
  };
  const baseApp = app("a1", "/pricing");
  const stampedApp = app("a1", "/pricing", {
    readyForDev: createReadyForDev(baseApp, "person", new Date("2026-12-04T12:00:00.000Z")),
  });
  const manyComments: DesignComment[] = Array.from({ length: 14 }, (_, index) =>
    comment(
      `cm-${index}`,
      "a1",
      index % 2 === 0 ? "open" : "sent",
      `2026-12-04T12:${String(index).padStart(2, "0")}:00.000Z`,
      index === 13 ? `${"a".repeat(239)}😀tail` : `Note ${index}`,
    ),
  );
  const doc: DesignCanvas = {
    ...emptyDesignCanvas(),
    frames: [note, app("bad", "pricing-no-slash"), stampedApp],
    comments: manyComments,
  };
  assert.equal(
    addHandoffChip({ chatId, workspaceId: "ws", doc, frameId: "n1", announce }),
    "not-found",
  );
  assert.equal(
    addHandoffChip({ chatId, workspaceId: "ws", doc, frameId: "bad", announce }),
    "not-found",
  );
  assert.equal(
    addHandoffChip({ chatId, workspaceId: "ws", doc, frameId: "missing", announce }),
    "not-found",
  );

  assert.equal(
    addHandoffChip({ chatId, workspaceId: "ws", doc, frameId: "a1", announce }),
    "added",
  );
  const [chip] = chips() as DesignHandoffChip[];
  assert.ok(chip);
  assert.equal(chip.comments?.length, 10);
  assert.equal(chip.unresolvedComments, 14);
  assert.match(designChipDetail(chip), /14 unresolved comments/u);
  assert.match(designChipDetail(chip), /14 comments/u);
  const newestNote = chip.comments![0]!.note;
  assert.equal(
    newestNote,
    "a".repeat(239),
    "surrogate pair at boundary is dropped rather than split",
  );
  const block = designElementsBlock([chip]);
  const [entry] = JSON.parse(
    block.slice(block.indexOf("\n[") + 1, block.lastIndexOf("\n</attached-design-elements>")),
  ) as [{ unresolvedComments?: number; comments?: unknown[] }];
  assert.equal(entry.unresolvedComments, 14);
  assert.equal(entry.comments?.length, 10);
});

test("H8: handoff comments strictly follow per-chat ownership when two chats share a frame", () => {
  const baseApp = app("a1", "/pricing");
  const stampedApp = app("a1", "/pricing", {
    readyForDev: createReadyForDev(baseApp, "person", new Date("2026-12-04T12:00:00.000Z")),
  });
  const otherChatId = `${chatId}-other`;
  const doc: DesignCanvas = {
    ...emptyDesignCanvas(),
    frames: [stampedApp],
    comments: [
      comment("c-a1", "a1", "open", "2026-12-04T12:01:00.000Z", "Chat A secret note", chatId),
      comment("c-a2", "a1", "sent", "2026-12-04T12:02:00.000Z", "Chat A sent note", chatId),
      comment("c-b1", "a1", "open", "2026-12-04T12:03:00.000Z", "Chat B private note", otherChatId),
    ],
  };

  // Chat A sees only Chat A's 2 unresolved comments.
  assert.equal(
    addHandoffChip({ chatId, workspaceId: "ws", doc, frameId: "a1", announce }),
    "added",
  );
  const chipA = chips()[0] as DesignHandoffChip;
  assert.equal(chipA.readyState, "stale");
  assert.deepEqual(chipA.staleReasons, ["open-comments"]);
  assert.equal(chipA.unresolvedComments, 2);
  assert.deepEqual(
    chipA.comments?.map((entry) => entry.commentId),
    ["c-a2", "c-a1"],
  );

  // Chat B sees only Chat B's 1 unresolved comment, never Chat A's.
  try {
    assert.equal(
      addHandoffChip({ chatId: otherChatId, workspaceId: "ws", doc, frameId: "a1", announce }),
      "added",
    );
    const chipB = (peekDesignElementChips(otherChatId)?.chips ?? [])[0] as DesignHandoffChip;
    assert.equal(chipB.unresolvedComments, 1);
    assert.deepEqual(
      chipB.comments?.map((entry) => entry.commentId),
      ["c-b1"],
    );

    // A third chat with no comments on the shared frame sees clean Ready and zero comments.
    const cleanChatId = `${chatId}-clean`;
    try {
      assert.equal(
        addHandoffChip({ chatId: cleanChatId, workspaceId: "ws", doc, frameId: "a1", announce }),
        "added",
      );
      const chipC = (peekDesignElementChips(cleanChatId)?.chips ?? [])[0] as DesignHandoffChip;
      assert.equal(chipC.readyState, "ready");
      assert.equal(chipC.staleReasons, undefined);
      assert.equal(chipC.unresolvedComments, undefined);
      assert.equal(chipC.comments, undefined);
    } finally {
      clearDesignElementChips(cleanChatId);
    }
  } finally {
    clearDesignElementChips(otherChatId);
  }
});
