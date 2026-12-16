import "../main/bots/test-dom";
import assert from "node:assert/strict";
import test from "node:test";
import { computeQuoteToolbarPlacement, resolveSelectionWithinScope } from "./selection-quote";

const VIEWPORT = {
  top: 100,
  left: 0,
  right: 800,
  bottom: 700,
  width: 800,
  height: 600,
};

test("computeQuoteToolbarPlacement places toolbar above short or backward selections and below multi-line forward selections", () => {
  const shortForward = computeQuoteToolbarPlacement({
    selectionRect: { top: 300, bottom: 320, left: 200, right: 360, width: 160, height: 20 },
    viewportRect: VIEWPORT,
    toolbarWidth: 86,
    toolbarHeight: 30,
    isBackward: false,
    isMultiLine: false,
  });
  assert.ok(shortForward);
  assert.equal(shortForward.placement, "above");
  assert.equal(shortForward.top, 262);

  const multiLineForward = computeQuoteToolbarPlacement({
    selectionRect: { top: 300, bottom: 380, left: 200, right: 500, width: 300, height: 80 },
    viewportRect: VIEWPORT,
    toolbarWidth: 86,
    toolbarHeight: 30,
    isBackward: false,
    isMultiLine: true,
  });
  assert.ok(multiLineForward);
  assert.equal(multiLineForward.placement, "below");
  assert.equal(multiLineForward.top, 388);

  const multiLineBackward = computeQuoteToolbarPlacement({
    selectionRect: { top: 300, bottom: 380, left: 200, right: 500, width: 300, height: 80 },
    viewportRect: VIEWPORT,
    toolbarWidth: 86,
    toolbarHeight: 30,
    isBackward: true,
    isMultiLine: true,
  });
  assert.ok(multiLineBackward);
  assert.equal(multiLineBackward.placement, "above");
  assert.equal(multiLineBackward.top, 262);
});

test("computeQuoteToolbarPlacement flips when near viewport edges, clamps horizontally, and hides when scrolled out of view", () => {
  const nearTop = computeQuoteToolbarPlacement({
    selectionRect: { top: 105, bottom: 125, left: 10, right: 50, width: 40, height: 20 },
    viewportRect: VIEWPORT,
    toolbarWidth: 86,
    toolbarHeight: 30,
    isBackward: false,
    isMultiLine: false,
  });
  assert.ok(nearTop);
  assert.equal(nearTop.placement, "below");
  assert.equal(nearTop.left, 8, "clamped to left padding");

  const scrolledOutAbove = computeQuoteToolbarPlacement({
    selectionRect: { top: 20, bottom: 80, left: 200, right: 400, width: 200, height: 60 },
    viewportRect: VIEWPORT,
    toolbarWidth: 86,
    toolbarHeight: 30,
    isBackward: false,
    isMultiLine: false,
  });
  assert.equal(scrolledOutAbove, null);
});

test("resolveSelectionWithinScope rejects selections inside streaming replies or ignored containers", () => {
  const root = document.createElement("div");
  const streamingRow = document.createElement("div");
  streamingRow.setAttribute("data-streaming-reply", "true");
  const streamingText = document.createTextNode("Streaming sentence");
  streamingRow.appendChild(streamingText);

  const settledRow = document.createElement("div");
  settledRow.setAttribute("data-quote-role", "assistant");
  const settledText = document.createTextNode("Settled sentence");
  settledRow.appendChild(settledText);

  root.appendChild(streamingRow);
  root.appendChild(settledRow);
  document.body.appendChild(root);

  try {
    const makeFakeSelection = (node: Text, text: string) =>
      ({
        isCollapsed: false,
        rangeCount: 1,
        anchorNode: node,
        anchorOffset: 0,
        focusNode: node,
        focusOffset: text.length,
        toString: () => text,
        getRangeAt: () => ({
          startContainer: node,
          endContainer: node,
          commonAncestorContainer: node,
          getBoundingClientRect: () => ({
            top: 200,
            bottom: 220,
            left: 100,
            right: 260,
            width: 160,
            height: 20,
          }),
          getClientRects: () => [
            { top: 200, bottom: 220, left: 100, right: 260, width: 160, height: 20 },
          ],
        }),
      }) as unknown as Selection;

    const streamingResolved = resolveSelectionWithinScope(
      makeFakeSelection(streamingText, "Streaming sentence"),
      root,
      () => ({ kind: "message", role: "assistant" }),
    );
    assert.equal(streamingResolved, null);

    const settledResolved = resolveSelectionWithinScope(
      makeFakeSelection(settledText, "Settled sentence"),
      root,
      () => ({ kind: "message", role: "assistant" }),
    );
    assert.ok(settledResolved);
    assert.equal(settledResolved.quote.text, "Settled sentence");
    assert.equal(settledResolved.isBackward, false);
    assert.equal(settledResolved.isMultiLine, false);
  } finally {
    root.remove();
  }
});
