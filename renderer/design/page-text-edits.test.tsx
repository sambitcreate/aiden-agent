// Installs happy-dom and the fake IPC bridge; must stay the first import.
import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, renderHook } from "@testing-library/react";
import { emptyDesignCanvas, type DesignCanvas } from "../shared/design-canvas/schema";
import type { DesignTextChange } from "../shared/design-canvas/text-edit";
import { usePageTextEdits } from "./page-text-edits";

afterEach(cleanup);

const DOC: DesignCanvas = { ...emptyDesignCanvas(), revision: 1, frames: [] };

/** The file the edits land in: each write replaces its words, as main's editText does. */
function pageFile(initial: string) {
  let text = initial;
  let failNext: "throw" | null = null;
  const calls = installBotTestIpc({
    "designCanvas:editText": (_chatId: unknown, _frameId: unknown, changes: unknown) => {
      if (failNext === "throw") {
        failNext = null;
        throw new Error("main went away");
      }
      for (const change of changes as DesignTextChange[]) {
        if (!text.includes(change.before)) return { ok: false, reason: "changed" };
        text = text.replace(change.before, change.after);
      }
      return { ok: true };
    },
  });
  return {
    calls,
    text: () => text,
    failNextWrite: () => {
      failNext = "throw";
    },
  };
}

function mountEdits(flushResults: boolean[] = []) {
  const { result } = renderHook(() =>
    usePageTextEdits({
      chatId: "chat-1",
      doc: DOC,
      pageWindow: () => null,
      queueComment: () => true,
      reload: () => undefined,
      flush: async () => flushResults.shift() ?? true,
    }),
  );
  return result;
}

async function settle() {
  for (let i = 0; i < 10; i++) await act(async () => {});
}

async function typeEdit(edits: ReturnType<typeof mountEdits>, before: string, after: string) {
  act(() =>
    edits.current.onMessage("f1", {
      type: "edit-end",
      cancelled: false,
      plain: true,
      changes: [{ before, after }],
      beforeHtml: before,
      afterHtml: after,
      element: null,
    }),
  );
  await settle();
}

test("two quick ⌘Zs where the first can't save the canvas still undo newest first", async () => {
  const file = pageFile("Hello world");
  const flushes: boolean[] = [];
  const edits = mountEdits(flushes);
  await typeEdit(edits, "Hello", "Howdy");
  await typeEdit(edits, "world", "there");
  assert.equal(file.text(), "Howdy there");

  // The first undo's canvas save fails; the second, pressed before it settled, goes through.
  flushes.push(false, true);
  act(() => {
    assert.equal(edits.current.undo(), true);
    assert.equal(edits.current.undo(), true);
  });
  await settle();
  assert.equal(file.text(), "Howdy world", "the newest edit is the one put back");

  assert.equal(edits.current.undo(), true);
  await settle();
  assert.equal(file.text(), "Hello world");
  assert.equal(edits.current.undo(), false, "nothing left to undo");

  assert.equal(edits.current.redo(), true);
  await settle();
  assert.equal(file.text(), "Howdy world", "redo replays the oldest undone edit first");
  assert.equal(edits.current.redo(), true);
  await settle();
  assert.equal(file.text(), "Howdy there");
});

test("an undo whose write never reaches the file keeps that edit for the next ⌘Z", async () => {
  const file = pageFile("Hello world");
  const edits = mountEdits();
  await typeEdit(edits, "Hello", "Howdy");
  await typeEdit(edits, "world", "there");

  file.failNextWrite();
  assert.equal(edits.current.undo(), true);
  await settle();
  assert.equal(file.text(), "Howdy there", "the failed write changed nothing");

  assert.equal(edits.current.undo(), true);
  await settle();
  assert.equal(file.text(), "Howdy world", "the retry undoes the same, newest edit");
  assert.equal(edits.current.undo(), true);
  await settle();
  assert.equal(file.text(), "Hello world");
});

test("⌘Z beyond the queued steps falls through, and a canvas change right after ⌘Z still lets it land", async () => {
  const file = pageFile("Hello world");
  const edits = mountEdits();
  await typeEdit(edits, "Hello", "Howdy");

  act(() => {
    assert.equal(edits.current.undo(), true);
    assert.equal(edits.current.undo(), false, "the only edit is already being undone");
    edits.current.forget();
  });
  await settle();
  assert.equal(file.text(), "Hello world", "the ⌘Z the person pressed is written");
  assert.equal(edits.current.undo(), false, "the canvas change took over the history");
  assert.equal(edits.current.redo(), false);
});
