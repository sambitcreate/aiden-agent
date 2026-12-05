// The one Edit text session on a live app frame (design mode v2 Phase 4b,
// S163, S171, S173, S187): what its page's messages may do, and the chip its
// end becomes.

// Installs happy-dom and the fake IPC bridge; must stay the first import.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { Toaster } from "../components/ui";
import type { DesignElementChip } from "../shared/design-canvas/element-chips";
import type { DesignTextChange } from "../shared/design-canvas/text-edit";
import {
  APP_TEXT_EDIT_ENTER_MS,
  leaveAppTextEdit,
  resetAppTextEditsForTests,
  startAppTextEdit,
  takePendingAppTextEdit,
  TEXT_EDIT_ADDED,
  usePendingAppTextEdit,
  TEXT_EDIT_TOO_LONG,
} from "./app-text-edits";
import {
  clearDesignElementChips,
  designElementChipTicket,
  peekDesignElementChips,
} from "./element-chip-store";
import { deliverFrameEvent } from "./frame-probe";

afterEach(() => {
  resetAppTextEditsForTests();
  clearDesignElementChips("chat-1");
  cleanup();
});

const ELEMENT: DesignElementChip = {
  kind: "element",
  id: "inspected",
  frameId: "app-1",
  frameTitle: "Home",
  frameKind: "app",
  look: "light",
  owners: ["Home"],
  selector: "#tagline",
  tag: "p",
  text: "Ship faster",
  route: "/",
  viewport: { width: 1280, height: 800 },
  component: "Tagline",
  source: "src/Home.tsx:8",
};

type Record = { said: string[]; left: number; used: number; crops: number };

function start(
  options: { frameId?: string; pageKey?: string; stale?: () => boolean } = {},
): Record & { requestId: string } {
  const record: Record = { said: [], left: 0, used: 0, crops: 0 };
  const ticket = designElementChipTicket("chat-1");
  startAppTextEdit({
    frameId: options.frameId ?? "app-1",
    pageKey: options.pageKey ?? "page#1",
    chatId: "chat-1",
    workspaceId: "ws-1",
    ticket,
    stale:
      options.stale ?? (() => designElementChipTicket("chat-1").generation !== ticket.generation),
    element: async () => ELEMENT,
    crop: async () => {
      record.crops += 1;
      return "data:image/png;base64,CROP";
    },
    leave: () => (record.left += 1),
    announce: (text) => record.said.push(text),
    pointUsed: () => (record.used += 1),
  });
  const requestId = takePendingAppTextEdit(options.frameId ?? "app-1", options.pageKey ?? "page#1");
  assert.ok(requestId);
  return {
    ...record,
    requestId,
    get said() {
      return record.said;
    },
    get left() {
      return record.left;
    },
    get used() {
      return record.used;
    },
    get crops() {
      return record.crops;
    },
  };
}

const pageElement = {
  selector: "#forged",
  text: "Forged",
  tag: "h1",
  rect: { x: 0, y: 0, w: 10, h: 10 },
};

function editStart(requestId: string, frameId = "app-1", pageKey = "page#1") {
  deliverFrameEvent(frameId, {
    type: "edit-start",
    pageKey,
    message: { type: "edit-start", requestId, element: pageElement },
  });
}

function editEnd(
  requestId: string,
  edit: { cancelled?: boolean; plain?: boolean; changes?: DesignTextChange[]; text?: string } = {},
  frameId = "app-1",
  pageKey = "page#1",
) {
  deliverFrameEvent(frameId, {
    type: "edit-end",
    pageKey,
    message: {
      type: "edit-end",
      requestId,
      cancelled: edit.cancelled ?? false,
      plain: edit.plain ?? true,
      changes: edit.changes ?? [{ before: "Ship faster", after: "Ship sooner" }],
      ...(edit.text !== undefined ? { text: edit.text } : {}),
      element: pageElement,
    },
  });
}

const chips = () => peekDesignElementChips("chat-1")?.chips ?? [];
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 20)));

test("a plain edit-end adds a text-edit chip with its changes and the inspected element's fields, leaves once, and announces", async () => {
  const edit = start();
  editStart(edit.requestId);
  editEnd(edit.requestId);
  await settle();
  const [chip] = chips();
  assert.equal(chip?.kind, "text-edit");
  const { id: _id, ...fields } = chip as unknown as DesignElementChip & {
    changes: DesignTextChange[];
  };
  const { id: _inspected, ...inspected } = ELEMENT;
  assert.deepEqual(fields, {
    ...inspected,
    kind: "text-edit",
    changes: [{ before: "Ship faster", after: "Ship sooner" }],
  } as unknown as typeof fields);
  assert.deepEqual(
    peekDesignElementChips("chat-1")?.crops.get(chip!.id),
    { mimeType: "image/png", data: "CROP" },
    "with the element's picture",
  );
  assert.equal(edit.left, 1);
  assert.equal(edit.used, 1, "a text-edit chip sends ask once");
  assert.deepEqual(edit.said, [TEXT_EDIT_ADDED]);
});

test("an edit-end with another request id, from another frame or page load, before edit-start, or with no session, adds nothing", async () => {
  const edit = start();
  editEnd(edit.requestId);
  await settle();
  assert.equal(chips().length, 0, "edit-end before edit-start");
  editStart("another");
  editStart(edit.requestId, "app-2");
  editStart(edit.requestId, "app-1", "page#2");
  editStart(edit.requestId);
  editEnd("another");
  editEnd(edit.requestId, {}, "app-2");
  editEnd(edit.requestId, {}, "app-1", "page#2");
  await settle();
  assert.equal(chips().length, 0);
  assert.equal(edit.left, 0);
  editEnd(edit.requestId);
  await settle();
  assert.equal(chips().length, 1, "the session's own end still counts");
  // The session is over: the same messages again add nothing.
  editStart(edit.requestId);
  editEnd(edit.requestId, { changes: [{ before: "Ship faster", after: "Again" }] });
  await settle();
  assert.equal(chips().length, 1);
  assert.deepEqual((chips()[0] as { changes: DesignTextChange[] }).changes, [
    { before: "Ship faster", after: "Ship sooner" },
  ]);
});

test("a second edit of the same element replaces the chip and sends no second ask", async () => {
  const first = start();
  editStart(first.requestId);
  editEnd(first.requestId);
  await settle();
  const second = start();
  editStart(second.requestId);
  editEnd(second.requestId, { changes: [{ before: "Ship faster", after: "Ship today" }] });
  await settle();
  assert.equal(chips().length, 1);
  assert.deepEqual((chips()[0] as { changes: DesignTextChange[] }).changes, [
    { before: "Ship faster", after: "Ship today" },
  ]);
  assert.equal(first.used, 1);
  assert.equal(second.used, 0, "the person already pointed at that element (S180)");
});

test("a non-plain edit-end adds a chip with after and no html", async () => {
  const edit = start();
  editStart(edit.requestId);
  editEnd(edit.requestId, { plain: false, changes: [], text: "Ship <b>sooner</b>" });
  await settle();
  const chip = chips()[0] as { after?: string; changes?: unknown; html?: unknown };
  assert.equal(chip.after, "Ship <b>sooner</b>", "the words, as text");
  assert.equal("changes" in chip, false);
  assert.equal("html" in chip, false);
});

test("a cancelled or unchanged edit adds nothing and leaves the frame", async () => {
  const cancelled = start();
  editStart(cancelled.requestId);
  editEnd(cancelled.requestId, { cancelled: true });
  await settle();
  const unchanged = start();
  editStart(unchanged.requestId);
  editEnd(unchanged.requestId, { changes: [{ before: "Ship faster", after: "Ship faster" }] });
  await settle();
  assert.equal(chips().length, 0);
  assert.equal(cancelled.left + unchanged.left, 2);
  assert.deepEqual([...cancelled.said, ...unchanged.said], []);
});

test("a 600-character change shows the too-long toast and adds nothing", async () => {
  render(<Toaster />);
  const edit = start();
  editStart(edit.requestId);
  editEnd(edit.requestId, { changes: [{ before: "Ship faster", after: "x".repeat(600) }] });
  await settle();
  assert.equal(chips().length, 0);
  assert.deepEqual(edit.said, [TEXT_EDIT_TOO_LONG]);
  assert.ok(await screen.findByText(TEXT_EDIT_TOO_LONG));
});

test("leaving the frame while editing asks to commit; the edit-end within 1 s still adds the chip, one after 1 s adds nothing (S187)", async () => {
  const edit = start();
  editStart(edit.requestId);
  assert.equal(leaveAppTextEdit("app-1"), true, "post edit-finish");
  assert.equal(leaveAppTextEdit("app-1"), false, "once");
  await act(async () => new Promise((resolve) => setTimeout(resolve, 500)));
  editEnd(edit.requestId);
  await settle();
  assert.equal(chips().length, 1);
  assert.equal(edit.left, 0, "it was already left");

  clearDesignElementChips("chat-1");
  const late = start();
  editStart(late.requestId);
  leaveAppTextEdit("app-1");
  await act(async () => new Promise((resolve) => setTimeout(resolve, 1100)));
  editEnd(late.requestId);
  await settle();
  assert.equal(chips().length, 0);
});

test("a chip clear between Edit text and edit-end makes the add stale (N3)", async () => {
  const edit = start();
  editStart(edit.requestId);
  clearDesignElementChips("chat-1");
  editEnd(edit.requestId);
  await settle();
  assert.equal(chips().length, 0);
  assert.equal(edit.used, 0);
  assert.deepEqual(edit.said, []);
});

test("a pending edit not taken within 1 s, taken on another page load, or outlived by a new page load is dropped", async () => {
  const ticket = designElementChipTicket("chat-1");
  const base = {
    frameId: "app-1",
    pageKey: "page#1",
    chatId: "chat-1",
    workspaceId: "ws-1",
    ticket,
    stale: () => false,
    element: async () => ELEMENT,
    crop: async () => undefined,
    leave: () => undefined,
    announce: () => undefined,
    pointUsed: () => undefined,
  };
  startAppTextEdit(base);
  await act(
    async () => new Promise((resolve) => setTimeout(resolve, APP_TEXT_EDIT_ENTER_MS + 100)),
  );
  assert.equal(takePendingAppTextEdit("app-1", "page#1"), null, "too late");
  startAppTextEdit(base);
  assert.equal(takePendingAppTextEdit("app-1", "page#2"), null, "another page load");
  assert.equal(takePendingAppTextEdit("app-1", "page#1"), null, "and the session is gone");
  startAppTextEdit(base);
  const requestId = takePendingAppTextEdit("app-1", "page#1")!;
  assert.equal(takePendingAppTextEdit("app-1", "page#1"), null, "taken once");
  deliverFrameEvent("app-1", { type: "ready", pageKey: "page#2" });
  editStart(requestId);
  editEnd(requestId);
  await settle();
  await waitFor(() => assert.equal(chips().length, 0));
});

test("a frame showing a pending edit stops showing it once its edit-begin is taken", async () => {
  function Pending() {
    return <span data-testid="pending">{usePendingAppTextEdit("app-1") ? "pending" : "idle"}</span>;
  }
  render(<Pending />);
  act(() => {
    startAppTextEdit({
      frameId: "app-1",
      pageKey: "page#1",
      chatId: "chat-1",
      workspaceId: "ws-1",
      ticket: designElementChipTicket("chat-1"),
      stale: () => false,
      element: async () => ELEMENT,
      crop: async () => undefined,
      leave: () => undefined,
      announce: () => undefined,
      pointUsed: () => undefined,
    });
  });
  assert.equal(screen.getByTestId("pending").textContent, "pending");
  act(() => {
    assert.ok(takePendingAppTextEdit("app-1", "page#1"));
  });
  assert.equal(screen.getByTestId("pending").textContent, "idle", "a taken edit isn't begun twice");
});
