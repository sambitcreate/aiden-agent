// The canvas's line to each live frame's page (design mode v2 Phase 4a, S122,
// S128): a request resolves with its own reply, from the page it was sent to,
// or null.

import assert from "node:assert/strict";
import test from "node:test";

import type { InspectCommand } from "../shared/design-canvas/inspect-values";
import {
  deliverFrameEvent,
  deliverFrameReply,
  frameProbe,
  frameScroll,
  onAnyFrameEvent,
  onFrameEvent,
  registerFrameProbe,
  requestFromFrame,
  type FrameProbe,
} from "./frame-probe";

let next = 0;
function probe(overrides: Partial<FrameProbe> = {}) {
  const posted: unknown[] = [];
  const frameId = `frame-${(next += 1)}`;
  const value: FrameProbe = {
    frameId,
    kind: "app",
    pageKey: "page-a",
    post: (command) => posted.push(command),
    pagePoint: () => [0, 0],
    screenRect: () => null,
    ...overrides,
  };
  return { value, posted, frameId: value.frameId };
}
const element = {
  selector: "#a",
  tag: "div",
  text: "",
  rect: { x: 0, y: 0, w: 1, h: 1 },
  crumbs: [],
  values: {},
} as never;

test("requestFromFrame resolves the matching reply only", async () => {
  const { value, posted } = probe();
  const off = registerFrameProbe(value);
  assert.equal(frameProbe(value.frameId), value);
  const command: InspectCommand = { type: "inspect-root", requestId: "r1" };
  const reply = requestFromFrame(value.frameId, command, 1000);
  assert.deepEqual(posted, [command], "the command went to the page");
  deliverFrameReply(value.frameId, "page-a", {
    type: "inspected",
    requestId: "other",
    element: null,
  });
  deliverFrameReply("another-frame", "page-a", {
    type: "inspected",
    requestId: "r1",
    element: null,
  });
  deliverFrameReply(value.frameId, "page-a", { type: "inspected", requestId: "r1", element });
  assert.deepEqual(await reply, { type: "inspected", requestId: "r1", element });
  off();
  assert.equal(frameProbe(value.frameId), null);
});

test("a reply with an older page key, or after unregistering, resolves null", async () => {
  const { value } = probe();
  const off = registerFrameProbe(value);
  const stale = requestFromFrame(value.frameId, { type: "inspect-root", requestId: "r1" }, 1000);
  deliverFrameReply(value.frameId, "page-old", { type: "inspected", requestId: "r1", element });
  assert.equal(await stale, null);

  const reloaded = requestFromFrame(value.frameId, { type: "inspect-root", requestId: "r2" }, 1000);
  // The page reloaded: a request sent to the old page has no answer coming.
  value.pageKey = "page-b";
  deliverFrameEvent(value.frameId, { type: "ready", pageKey: "page-b" });
  assert.equal(await reloaded, null);

  const gone = requestFromFrame(value.frameId, { type: "inspect-root", requestId: "r3" }, 1000);
  off();
  assert.equal(await gone, null);
  assert.equal(
    await requestFromFrame(value.frameId, { type: "inspect-root", requestId: "r4" }, 1000),
    null,
    "no probe, no request",
  );
});

test("a reply past the timeout resolves null", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { value } = probe();
  const off = registerFrameProbe(value);
  const slow = requestFromFrame(value.frameId, { type: "inspect-root", requestId: "r1" }, 2000);
  t.mock.timers.tick(2000);
  assert.equal(await slow, null);
  deliverFrameReply(value.frameId, "page-a", { type: "inspected", requestId: "r1", element });
  off();
});

test("frameScroll is the latest scroll of the page on screen; a new page starts at the top", () => {
  const { value } = probe();
  const off = registerFrameProbe(value);
  const heard: string[] = [];
  const unlisten = onFrameEvent(value.frameId, (event) => heard.push(event.type));
  const everywhere: string[] = [];
  const unlistenAll = onAnyFrameEvent((frameId, event) =>
    everywhere.push(`${frameId === value.frameId ? "this" : frameId}:${event.type}`),
  );
  assert.deepEqual(frameScroll(value.frameId), { x: 0, y: 0 });
  deliverFrameEvent(value.frameId, { type: "scroll", x: 0, y: 340 });
  assert.deepEqual(frameScroll(value.frameId), { x: 0, y: 340 });
  deliverFrameEvent(value.frameId, { type: "hmr" });
  assert.deepEqual(frameScroll(value.frameId), { x: 0, y: 340 }, "a hot update keeps the scroll");
  deliverFrameEvent(value.frameId, { type: "ready", pageKey: "page-b" });
  assert.deepEqual(frameScroll(value.frameId), { x: 0, y: 0 });
  assert.deepEqual(heard, ["scroll", "hmr", "ready"]);
  deliverFrameEvent("other-frame", { type: "hmr" });
  assert.deepEqual(
    everywhere,
    ["this:scroll", "this:hmr", "this:ready", "other-frame:hmr"],
    "every frame's events, with the frame",
  );
  assert.equal(heard.length, 3, "a frame's own listener hears only its frame");
  unlisten();
  unlistenAll();
  deliverFrameEvent(value.frameId, { type: "hmr" });
  assert.equal(heard.length, 3);
  assert.equal(everywhere.length, 4);
  off();
});
