import assert from "node:assert/strict";
import test from "node:test";
import { parseWorkflowDocV1 } from "../../main/services/create-images/workflow-schema";
import { IMAGE_WORKFLOW_LIMITS, type WorkflowDocV1 } from "../shared/images/schema";
import { countNonDefaultAdvancedParams } from "./editor-core";
import { imageInputNodeForAsset } from "./node-dimensions-core";
import {
  AUTO_ARRANGE_COLUMN_GAP,
  AUTO_ARRANGE_HORIZONTAL_GAP,
  AUTO_ARRANGE_VERTICAL_GAP,
  applyEditorOp,
  computeDragParentChanges,
  createAutosave,
  createSession,
  documentToSave,
  sessionReducer,
  type AutosaveState,
  type SaveOutcome,
} from "./workflow-session-core";

const at = { x: 0, y: 0 };
const base: WorkflowDocV1 = {
  schemaVersion: 1, id: "wf", title: "T", revision: 1, createdAt: 0, updatedAt: 0, settings: { concurrency: 2 },
  nodes: [
    { id: "p", type: "prompt", position: at, data: { text: "" } },
    { id: "g", type: "generate-image", position: at, data: { count: 1 } },
    { id: "o", type: "output", position: at, data: {} },
  ],
  edges: [{ id: "e1", source: "g", sourcePort: "images", target: "o", targetPort: "images" }],
};

test("an edit that would break the graph is refused and the document is unchanged", () => {
  const session = sessionReducer(createSession(base), {
    type: "op",
    op: { type: "connect", edgeId: "bad", source: "p", sourcePort: "text", target: "g", targetPort: "references" },
  });
  assert.equal(session.history.present, base);
  assert.match(session.message ?? "", /cannot connect/u);
  assert.equal(sessionReducer(session, { type: "dismiss" }).message, null);
});

test("removing a node removes its connections", () => {
  const result = applyEditorOp(base, { type: "remove", nodeIds: ["g"], edgeIds: [] });
  assert.ok(result.ok);
  assert.deepEqual(result.doc.nodes.map((node) => node.id), ["p", "o"]);
  assert.deepEqual(result.doc.edges, []);
});

test("typing in one prompt is one undo step, and the viewport is never undone", () => {
  let session = createSession(base);
  session = sessionReducer(session, { type: "op", op: { type: "set-prompt", nodeId: "p", text: "A" } });
  session = sessionReducer(session, { type: "op", op: { type: "set-prompt", nodeId: "p", text: "A red bicycle" } });
  session = sessionReducer(session, { type: "viewport", viewport: { x: 10, y: 20, zoom: 2 } });
  assert.deepEqual(documentToSave(session).viewport, { x: 10, y: 20, zoom: 2 });
  assert.equal(session.history.past.length, 1);
  session = sessionReducer(session, { type: "undo" });
  assert.deepEqual(session.history.present.nodes[0]?.data, { text: "" });
  assert.deepEqual(session.viewport, { x: 10, y: 20, zoom: 2 });
  session = sessionReducer(session, { type: "redo" });
  assert.deepEqual(session.history.present.nodes[0]?.data, { text: "A red bicycle" });
});

function fakeTimers() {
  const pending = new Map<number, () => void>();
  let next = 0;
  return {
    setTimer: (callback: () => void) => {
      next += 1;
      pending.set(next, callback);
      return next;
    },
    clearTimer: (handle: unknown) => {
      pending.delete(handle as number);
    },
    fire: () => {
      const callbacks = [...pending.values()];
      pending.clear();
      for (const callback of callbacks) callback();
    },
    size: () => pending.size,
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  return { promise: new Promise<T>((done) => (resolve = done)), resolve };
}

const titled = (title: string): WorkflowDocV1 => ({ ...base, title });

test("autosave collapses quick edits into one save of the newest document", async () => {
  const timers = fakeTimers();
  const saves: Array<[string, number]> = [];
  const states: AutosaveState[] = [];
  const autosave = createAutosave({
    delayMs: 800,
    baseRevision: 1,
    ...timers,
    save: async (document, baseRevision) => {
      saves.push([document.title, baseRevision]);
      return { ok: true, revision: baseRevision + 1 };
    },
    onState: (state) => states.push(state),
  });
  autosave.schedule(titled("One"));
  autosave.schedule(titled("Two"));
  assert.equal(timers.size(), 1);
  assert.deepEqual(states[states.length - 1], { dirty: true, saving: false, conflict: false, deleted: false, error: null });
  timers.fire();
  await autosave.flush();
  assert.deepEqual(saves, [["Two", 1]]);
  assert.deepEqual(states[states.length - 1], { dirty: false, saving: false, conflict: false, deleted: false, error: null });
});

test("flush waits for the save in flight, then saves the newest edit on the returned revision", async () => {
  const timers = fakeTimers();
  const first = deferred<SaveOutcome>();
  const saves: Array<[string, number]> = [];
  const autosave = createAutosave({
    delayMs: 800,
    baseRevision: 4,
    ...timers,
    save: (document, baseRevision) => {
      saves.push([document.title, baseRevision]);
      return saves.length === 1 ? first.promise : Promise.resolve({ ok: true, revision: baseRevision + 1 });
    },
    onState: () => undefined,
  });
  autosave.schedule(titled("A"));
  timers.fire();
  autosave.schedule(titled("B"));
  const flushed = autosave.flush();
  first.resolve({ ok: true, revision: 5 });
  assert.deepEqual(await flushed, { ok: true, revision: 6 });
  assert.deepEqual(saves, [["A", 4], ["B", 5]]);
  assert.equal(timers.size(), 0);
});

test("a conflict stops autosave, keeps the edit unsaved and is reported", async () => {
  const timers = fakeTimers();
  let saves = 0;
  const states: AutosaveState[] = [];
  const autosave = createAutosave({
    delayMs: 800,
    baseRevision: 1,
    ...timers,
    save: async () => {
      saves += 1;
      return { ok: false, reason: "conflict" };
    },
    onState: (state) => states.push(state),
  });
  autosave.schedule(titled("Mine"));
  assert.deepEqual(await autosave.flush(), { ok: false, revision: 1 });
  autosave.schedule(titled("Again"));
  assert.equal(timers.size(), 0);
  assert.equal(saves, 1);
  assert.deepEqual(states[states.length - 1], { dirty: true, saving: false, conflict: true, deleted: false, error: null });
});

test("a save that throws before returning a promise still settles flush, and a later save succeeds", async () => {
  const timers = fakeTimers();
  const saves: string[] = [];
  const states: AutosaveState[] = [];
  const autosave = createAutosave({
    delayMs: 800,
    baseRevision: 1,
    ...timers,
    save: (document, baseRevision) => {
      saves.push(document.title);
      if (saves.length === 1) throw new Error("The save channel is closed.");
      return Promise.resolve({ ok: true, revision: baseRevision + 1 });
    },
    onState: (state) => states.push(state),
  });
  autosave.schedule(titled("First"));
  assert.deepEqual(await autosave.flush(), { ok: false, revision: 1 });
  assert.deepEqual(states[states.length - 1], {
    dirty: true, saving: false, conflict: false, deleted: false, error: "The save channel is closed.",
  });
  autosave.schedule(titled("Second"));
  timers.fire();
  assert.deepEqual(await autosave.flush(), { ok: true, revision: 2 });
  assert.deepEqual(saves, ["First", "Second"]);
  assert.deepEqual(states[states.length - 1], { dirty: false, saving: false, conflict: false, deleted: false, error: null });
});

test("a failed save reports the server's reason, and retrying with flush saves the same edit", async () => {
  const timers = fakeTimers();
  const outcomes: SaveOutcome[] = [
    { ok: false, reason: "invalid", issues: ["An image in this workflow is no longer available."] },
    { ok: true, revision: 3 },
  ];
  const saved: string[] = [];
  const states: AutosaveState[] = [];
  const autosave = createAutosave({
    delayMs: 800,
    baseRevision: 2,
    ...timers,
    save: async (document) => {
      saved.push(document.title);
      return outcomes.shift()!;
    },
    onState: (state) => states.push(state),
  });
  autosave.schedule(titled("Mine"));
  assert.equal((await autosave.flush()).ok, false);
  assert.equal(states[states.length - 1]?.error, "An image in this workflow is no longer available.");
  assert.deepEqual(await autosave.flush(), { ok: true, revision: 3 });
  assert.deepEqual(saved, ["Mine", "Mine"]);
  assert.equal(states[states.length - 1]?.error, null);
});

test("saving a workflow that was deleted is reported as deleted, not as a conflict, and stops autosave", async () => {
  const timers = fakeTimers();
  let saves = 0;
  const states: AutosaveState[] = [];
  const autosave = createAutosave({
    delayMs: 800,
    baseRevision: 1,
    ...timers,
    save: async () => {
      saves += 1;
      return { ok: false, reason: "not-found" };
    },
    onState: (state) => states.push(state),
  });
  autosave.schedule(titled("Mine"));
  assert.deepEqual(await autosave.flush(), { ok: false, revision: 1 });
  autosave.schedule(titled("Again"));
  assert.equal(timers.size(), 0);
  assert.equal(saves, 1);
  assert.deepEqual(states[states.length - 1], { dirty: true, saving: false, conflict: false, deleted: true, error: null });
});

test("a far pan or zoom is saved inside the bounds the workflow schema accepts", () => {
  const limit = IMAGE_WORKFLOW_LIMITS.positionLimit;
  let session = sessionReducer(createSession(base), { type: "viewport", viewport: { x: -5 * limit, y: 3 * limit, zoom: 40 } });
  assert.deepEqual(documentToSave(session).viewport, { x: -limit, y: limit, zoom: IMAGE_WORKFLOW_LIMITS.maxZoom });
  session = sessionReducer(session, { type: "viewport", viewport: { x: Number.NaN, y: 12, zoom: 0.001 } });
  assert.deepEqual(documentToSave(session).viewport, { x: 0, y: 12, zoom: IMAGE_WORKFLOW_LIMITS.minZoom });
});

test("Use as Input adds an Image Input holding the image at the middle of the view, as one undo step the store accepts", () => {
  const generated = { assetId: "c".repeat(64), width: 1600, height: 900 };
  const viewport = { x: -200, y: 100, zoom: 0.5 };
  const pane = { width: 1000, height: 600 };
  const node = imageInputNodeForAsset(generated, "use-as-input", viewport, pane);
  const session = sessionReducer(createSession(base), { type: "op", op: { type: "add-node", node } });
  const added = session.history.present.nodes.find((candidate) => candidate.id === "use-as-input");
  assert.ok(added?.type === "image-input");
  assert.equal(added.data.assetId, generated.assetId);
  // The node's centre, mapped back to screen pixels, is the canvas pane's centre.
  const size = added.dimensions!;
  const screen = (flow: number, offset: number) => flow * viewport.zoom + offset;
  assert.ok(Math.abs(screen(added.position.x + size.width / 2, viewport.x) - pane.width / 2) <= 1);
  assert.ok(Math.abs(screen(added.position.y + size.height / 2, viewport.y) - pane.height / 2) <= 1);
  // Sized to the image's landscape aspect.
  assert.ok(size.height < size.width);
  // The main process's schema accepts the saved document with the generated asset in it.
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);
  // One Undo removes it.
  assert.equal(sessionReducer(session, { type: "undo" }).history.present, base);
});

test("set-node-params updates Generate Image params within schema bounds, coalesces negativePrompt typing, and undoes cleanly", () => {
  let session = createSession(base);
  session = sessionReducer(session, {
    type: "op",
    op: {
      type: "set-node-params",
      nodeId: "g",
      params: { aspectRatio: "16:9", count: 3 },
    },
  });
  let gen = session.history.present.nodes.find((node) => node.id === "g");
  assert.ok(gen?.type === "generate-image");
  assert.equal(gen.data.aspectRatio, "16:9");
  assert.equal(gen.data.count, 3);
  assert.equal(countNonDefaultAdvancedParams(gen.data), 0);

  session = sessionReducer(session, {
    type: "op",
    op: {
      type: "set-node-params",
      nodeId: "g",
      params: {
        resolution: "2K",
        seed: 42,
        guidanceScale: 7.5,
        steps: 30,
        outputFormat: "webp",
        quality: "high",
      },
    },
  });
  gen = session.history.present.nodes.find((node) => node.id === "g");
  assert.ok(gen?.type === "generate-image");
  assert.equal(countNonDefaultAdvancedParams(gen.data), 6);
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);

  // Consecutive negativePrompt edits coalesce into one undo step.
  session = sessionReducer(session, { type: "op", op: { type: "set-node-params", nodeId: "g", params: { negativePrompt: "blurry" } } });
  session = sessionReducer(session, { type: "op", op: { type: "set-node-params", nodeId: "g", params: { negativePrompt: "blurry, watermark" } } });
  gen = session.history.present.nodes.find((node) => node.id === "g");
  assert.ok(gen?.type === "generate-image");
  assert.equal(gen.data.negativePrompt, "blurry, watermark");
  assert.equal(countNonDefaultAdvancedParams(gen.data), 7);
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);

  // Undoing once reverts the entire coalesced negativePrompt edit back to unset.
  const undonePrompt = sessionReducer(session, { type: "undo" });
  const genAfterUndo = undonePrompt.history.present.nodes.find((node) => node.id === "g");
  assert.ok(genAfterUndo?.type === "generate-image");
  assert.equal(genAfterUndo.data.negativePrompt, undefined);
  assert.equal(countNonDefaultAdvancedParams(genAfterUndo.data), 6);

  // Clearing optional params omits their keys so strict schema validation stays happy.
  const cleared = sessionReducer(session, {
    type: "op",
    op: {
      type: "set-node-params",
      nodeId: "g",
      params: {
        aspectRatio: undefined,
        resolution: undefined,
        seed: undefined,
        negativePrompt: undefined,
        guidanceScale: undefined,
        steps: undefined,
        outputFormat: undefined,
        quality: undefined,
      },
    },
  });
  const clearedGen = cleared.history.present.nodes.find((node) => node.id === "g");
  assert.ok(clearedGen?.type === "generate-image");
  assert.equal(countNonDefaultAdvancedParams(clearedGen.data), 0);
  assert.equal("seed" in clearedGen.data, false);
  assert.equal("aspectRatio" in clearedGen.data, false);
  assert.equal(parseWorkflowDocV1(documentToSave(cleared)).ok, true);
});

test("new node editor ops update compare, annotation, llm-prompt, prompt-list, and group cleanly within schema v1", () => {
  const rich: WorkflowDocV1 = {
    ...base,
    nodes: [
      { id: "cmp", type: "image-compare", position: at, data: { mode: "slider" } },
      { id: "ann", type: "annotation", position: at, data: { mode: "annotate" } },
      { id: "llm", type: "llm-prompt", position: at, data: { preset: "expand" } },
      { id: "pl", type: "prompt-list", position: at, data: { items: ["alpha"] } },
      { id: "grp", type: "group", position: { x: 100, y: 200 }, dimensions: { width: 560, height: 360 }, data: { label: "Batch", color: "neutral" } },
      { id: "child", type: "prompt", position: { x: 25, y: 40 }, parentId: "grp", data: { text: "inside" } },
    ],
    edges: [],
  };
  let session = createSession(rich);

  // Compare mode
  session = sessionReducer(session, { type: "op", op: { type: "set-compare-mode", nodeId: "cmp", mode: "side-by-side" } });
  const cmp = session.history.present.nodes.find((n) => n.id === "cmp");
  assert.ok(cmp?.type === "image-compare" && cmp.data.mode === "side-by-side");

  // Annotation save + clear
  const assetId = "d".repeat(64);
  session = sessionReducer(session, {
    type: "op",
    op: { type: "set-annotation", nodeId: "ann", annotatedAssetId: assetId, strokesJson: "[]", mode: "mask" },
  });
  let ann = session.history.present.nodes.find((n) => n.id === "ann");
  assert.ok(ann?.type === "annotation" && ann.data.annotatedAssetId === assetId && ann.data.mode === "mask");
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);

  session = sessionReducer(session, { type: "op", op: { type: "set-annotation", nodeId: "ann", clearAsset: true } });
  ann = session.history.present.nodes.find((n) => n.id === "ann");
  assert.ok(ann?.type === "annotation" && ann.data.annotatedAssetId === undefined && ann.data.strokesJson === undefined);

  // LLM prompt preset + model + coalesced systemPrompt typing
  session = sessionReducer(session, {
    type: "op",
    op: { type: "set-llm-prompt", nodeId: "llm", patch: { preset: "photorealistic", model: { provider: "openai", id: "gpt-4o-mini" } } },
  });
  const historyBeforeSys = session.history.past.length;
  session = sessionReducer(session, { type: "op", op: { type: "set-llm-prompt", nodeId: "llm", patch: { systemPrompt: "Use 35mm" } } });
  session = sessionReducer(session, { type: "op", op: { type: "set-llm-prompt", nodeId: "llm", patch: { systemPrompt: "Use 35mm film" } } });
  assert.equal(session.history.past.length, historyBeforeSys + 1);
  // Clearing model omits the key cleanly.
  session = sessionReducer(session, { type: "op", op: { type: "set-llm-prompt", nodeId: "llm", patch: { model: undefined } } });
  const llm = session.history.present.nodes.find((n) => n.id === "llm");
  assert.ok(llm?.type === "llm-prompt" && !("model" in llm.data) && llm.data.systemPrompt === "Use 35mm film");

  // Prompt list enforces 1..16 bounds and coalesces typing
  session = sessionReducer(session, {
    type: "op",
    op: { type: "set-prompt-list", nodeId: "pl", items: Array.from({ length: 20 }, (_, i) => `item ${i}`), coalesce: false },
  });
  const pl = session.history.present.nodes.find((n) => n.id === "pl");
  assert.ok(pl?.type === "prompt-list" && pl.data.items.length === 16);

  // Group update + resize + deleting group detaches child parentId and restores absolute coords
  session = sessionReducer(session, {
    type: "op",
    op: { type: "set-group", nodeId: "grp", patch: { label: "Lighting", color: "purple", collapsed: true } },
  });
  session = sessionReducer(session, {
    type: "op",
    op: { type: "resize-node", nodeId: "grp", dimensions: { width: 720, height: 480 } },
  });
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);

  session = sessionReducer(session, { type: "op", op: { type: "remove", nodeIds: ["grp"], edgeIds: [] } });
  const detachedChild = session.history.present.nodes.find((n) => n.id === "child");
  assert.ok(detachedChild && detachedChild.parentId === undefined);
  assert.deepEqual(detachedChild.position, { x: 125, y: 240 });
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);
});

test("resize-node clamps per-type minimums, reset-node-dimensions clears custom size, and rename-node updates titles cleanly", () => {
  let session = createSession(base);
  // Attempting to shrink a prompt below 220x140 clamps to MIN_NODE_DIMENSIONS.prompt.
  session = sessionReducer(session, {
    type: "op",
    op: { type: "resize-node", nodeId: "p", dimensions: { width: 120, height: 90 }, position: { x: 10, y: 20 } },
  });
  let prompt = session.history.present.nodes.find((n) => n.id === "p")!;
  assert.deepEqual(prompt.dimensions, { width: 220, height: 140 });
  assert.deepEqual(prompt.position, { x: 10, y: 20 });
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);

  // Resetting size removes stored dimensions in 1 undo step.
  session = sessionReducer(session, { type: "op", op: { type: "reset-node-dimensions", nodeId: "p" } });
  prompt = session.history.present.nodes.find((n) => n.id === "p")!;
  assert.equal(prompt.dimensions, undefined);
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);
  assert.deepEqual(sessionReducer(session, { type: "undo" }).history.present.nodes.find((n) => n.id === "p")?.dimensions, {
    width: 220,
    height: 140,
  });

  // Renaming clamps to maxTitleLength and clearing resets title back to undefined.
  session = sessionReducer(session, {
    type: "op",
    op: { type: "rename-node", nodeId: "p", title: "  Hero Prompt  " },
  });
  assert.equal(session.history.present.nodes.find((n) => n.id === "p")?.title, "Hero Prompt");
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);

  session = sessionReducer(session, {
    type: "op",
    op: { type: "rename-node", nodeId: "p", title: "   " },
  });
  assert.equal(session.history.present.nodes.find((n) => n.id === "p")?.title, undefined);
  assert.equal("title" in session.history.present.nodes.find((n) => n.id === "p")!, false);
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);
});

test("reconnect-edge and split-edge rewire and insert nodes atomically in one undo step", () => {
  const wired: WorkflowDocV1 = {
    ...base,
    nodes: [
      { id: "p1", type: "prompt", position: { x: 0, y: 0 }, data: { text: "one" } },
      { id: "p2", type: "prompt", position: { x: 0, y: 200 }, data: { text: "two" } },
      { id: "g", type: "generate-image", position: { x: 400, y: 0 }, data: { count: 1 } },
      { id: "o", type: "output", position: { x: 800, y: 0 }, data: {} },
    ],
    edges: [
      { id: "e-text", source: "p1", sourcePort: "text", target: "g", targetPort: "prompt" },
      { id: "e-img", source: "g", sourcePort: "images", target: "o", targetPort: "images" },
    ],
  };
  let session = createSession(wired);

  // Reconnect text edge from p1 -> g to p2 -> g (single-connection target port!).
  session = sessionReducer(session, {
    type: "op",
    op: { type: "reconnect-edge", edgeId: "e-text", source: "p2", sourcePort: "text", target: "g", targetPort: "prompt" },
  });
  assert.equal(session.history.present.edges.find((e) => e.id === "e-text")?.source, "p2");
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);
  assert.equal(sessionReducer(session, { type: "undo" }).history.present.edges.find((e) => e.id === "e-text")?.source, "p1");

  // Split text wire with LLM Prompt in 1 atomic undo step.
  const beforeSplit = session.history.present;
  session = sessionReducer(session, {
    type: "op",
    op: {
      type: "split-edge",
      edgeId: "e-text",
      node: { id: "llm-1", type: "llm-prompt", position: { x: 200, y: 100 }, data: { preset: "expand" } },
      incomingEdgeId: "e-in",
      incomingPort: "prompt",
      outgoingEdgeId: "e-out",
      outgoingPort: "text",
    },
  });
  assert.equal(session.history.present.edges.some((e) => e.id === "e-text"), false);
  assert.ok(session.history.present.edges.some((e) => e.id === "e-in" && e.source === "p2" && e.target === "llm-1"));
  assert.ok(session.history.present.edges.some((e) => e.id === "e-out" && e.source === "llm-1" && e.target === "g"));
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);
  assert.deepEqual(sessionReducer(session, { type: "undo" }).history.present, beforeSplit);

  // Split images wire with Annotation in 1 atomic undo step.
  session = sessionReducer(session, {
    type: "op",
    op: {
      type: "split-edge",
      edgeId: "e-img",
      node: { id: "ann-1", type: "annotation", position: { x: 600, y: 0 }, data: { mode: "annotate" } },
      incomingEdgeId: "e-ann-in",
      incomingPort: "source",
      outgoingEdgeId: "e-ann-out",
      outgoingPort: "image",
    },
  });
  assert.ok(session.history.present.edges.some((e) => e.id === "e-ann-in" && e.source === "g" && e.target === "ann-1"));
  assert.ok(session.history.present.edges.some((e) => e.id === "e-ann-out" && e.source === "ann-1" && e.target === "o"));
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);
});

test("group-nodes, ungroup-nodes, drag-into/out-of group, nudge-nodes, and auto-arrange work cleanly and pass schema", () => {
  const ungrouped: WorkflowDocV1 = {
    ...base,
    nodes: [
      { id: "p", type: "prompt", position: { x: 100, y: 100 }, data: { text: "cat" } },
      { id: "g", type: "generate-image", position: { x: 500, y: 120 }, data: { count: 1 } },
      { id: "o", type: "output", position: { x: 900, y: 100 }, data: {} },
    ],
    edges: [
      { id: "e1", source: "p", sourcePort: "text", target: "g", targetPort: "prompt" },
      { id: "e2", source: "g", sourcePort: "images", target: "o", targetPort: "images" },
    ],
  };
  let session = createSession(ungrouped);

  // Group p and g into grp-1.
  session = sessionReducer(session, {
    type: "op",
    op: { type: "group-nodes", groupId: "grp-1", nodeIds: ["p", "g"], label: "Core" },
  });
  const grp = session.history.present.nodes.find((n) => n.id === "grp-1")!;
  const groupedP = session.history.present.nodes.find((n) => n.id === "p")!;
  assert.equal(grp.type, "group");
  assert.equal(groupedP.parentId, "grp-1");
  assert.equal(groupedP.position.x + grp.position.x, 100);
  assert.equal(groupedP.position.y + grp.position.y, 100);
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);

  // Dragging top-level node `o` inside `grp-1` attaches it; dragging `p` completely outside detaches it.
  const attachChanges = computeDragParentChanges(
    session.history.present,
    new Map([["o", { x: grp.position.x + 60, y: grp.position.y + 60 }]]),
  );
  assert.equal(attachChanges.length, 1);
  assert.equal(attachChanges[0]?.parentId, "grp-1");

  const detachChanges = computeDragParentChanges(
    session.history.present,
    new Map([["p", { x: 2000, y: 2000 }]]),
  );
  assert.equal(detachChanges.length, 1);
  assert.equal(detachChanges[0]?.parentId, null);

  // Coalescing set-node-parent with move-nodes keeps drag-into-group as 1 undo step.
  const beforeDrag = session.history.present;
  session = sessionReducer(session, {
    type: "op",
    op: { type: "move-nodes", positions: [{ id: "o", position: { x: grp.position.x + 60, y: grp.position.y + 60 } }] },
  });
  session = sessionReducer(session, {
    type: "op",
    op: {
      type: "set-node-parent",
      nodeId: "o",
      parentId: "grp-1",
      position: { x: 60, y: 60 },
      coalesceWithMove: true,
    },
  });
  assert.equal(session.history.present.nodes.find((n) => n.id === "o")?.parentId, "grp-1");
  assert.deepEqual(sessionReducer(session, { type: "undo" }).history.present, beforeDrag);

  // Nudging both group and child does not double-move the child.
  const childPosBeforeNudge = session.history.present.nodes.find((n) => n.id === "p")!.position;
  const grpPosBeforeNudge = session.history.present.nodes.find((n) => n.id === "grp-1")!.position;
  session = sessionReducer(session, {
    type: "op",
    op: { type: "nudge-nodes", nodeIds: ["grp-1", "p"], dx: 12, dy: 48 },
  });
  assert.deepEqual(session.history.present.nodes.find((n) => n.id === "grp-1")?.position, {
    x: grpPosBeforeNudge.x + 12,
    y: grpPosBeforeNudge.y + 48,
  });
  assert.deepEqual(session.history.present.nodes.find((n) => n.id === "p")?.position, childPosBeforeNudge);

  // Ungrouping restores absolute coordinates and removes the group.
  session = sessionReducer(session, { type: "op", op: { type: "ungroup-nodes", groupId: "grp-1" } });
  assert.equal(session.history.present.nodes.some((n) => n.id === "grp-1"), false);
  assert.equal(session.history.present.nodes.every((n) => n.parentId === undefined), true);
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);

  // Auto-arrange lays out topological columns with 460px horizontal gap and 36px vertical gap.
  const branching: WorkflowDocV1 = {
    ...ungrouped,
    nodes: [
      { id: "p1", type: "prompt", position: { x: 500, y: 10 }, dimensions: { width: 280, height: 160 }, data: { text: "a" } },
      { id: "p2", type: "prompt", position: { x: 500, y: 200 }, dimensions: { width: 280, height: 160 }, data: { text: "b" } },
      { id: "g", type: "generate-image", position: { x: 10, y: 50 }, data: { count: 1 } },
      { id: "o", type: "output", position: { x: 0, y: 0 }, data: {} },
    ],
    edges: [
      { id: "e1", source: "p1", sourcePort: "text", target: "g", targetPort: "prompt" },
      { id: "e2", source: "g", sourcePort: "images", target: "o", targetPort: "images" },
    ],
  };
  const arranged = applyEditorOp(branching, { type: "auto-arrange" });
  assert.ok(arranged.ok);
  const pos = (id: string) => arranged.doc.nodes.find((n) => n.id === id)!.position;
  assert.equal(pos("p1").x, 80);
  assert.equal(pos("p2").x, 80);
  assert.equal(pos("p2").y - pos("p1").y, 160 + AUTO_ARRANGE_VERTICAL_GAP);
  assert.equal(pos("g").x - pos("p1").x, AUTO_ARRANGE_HORIZONTAL_GAP);
  assert.equal(pos("o").x - pos("g").x, AUTO_ARRANGE_HORIZONTAL_GAP);
  assert.equal(parseWorkflowDocV1(arranged.doc).ok, true);
});

test("auto-arrange spaces columns dynamically from each column's widest node so wide resized nodes keep full port-label gutter", () => {
  const wideDoc: WorkflowDocV1 = {
    ...base,
    nodes: [
      { id: "p-wide", type: "prompt", title: "Hero Concept", position: { x: 0, y: 0 }, dimensions: { width: 440, height: 220 }, data: { text: "cinematic" } },
      { id: "p-narrow", type: "prompt", position: { x: 0, y: 260 }, dimensions: { width: 240, height: 140 }, data: { text: "style" } },
      { id: "g", type: "generate-image", position: { x: 100, y: 0 }, data: { count: 1 } },
      { id: "o", type: "output", position: { x: 200, y: 0 }, data: {} },
    ],
    edges: [
      { id: "e1", source: "p-wide", sourcePort: "text", target: "g", targetPort: "prompt" },
      { id: "e2", source: "g", sourcePort: "images", target: "o", targetPort: "images" },
    ],
  };

  const arranged = applyEditorOp(wideDoc, { type: "auto-arrange", measured: { g: { width: 380, height: 280 } } });
  assert.ok(arranged.ok);
  const pos = (id: string) => arranged.doc.nodes.find((n) => n.id === id)!.position;
  // Column 0 has a 440px wide resized node -> next column starts at 440 + AUTO_ARRANGE_COLUMN_GAP (180px clear gutter).
  assert.equal(pos("g").x - pos("p-wide").x, 440 + AUTO_ARRANGE_COLUMN_GAP);
  assert.equal(pos("g").x - (pos("p-wide").x + 440), AUTO_ARRANGE_COLUMN_GAP);
  // Column 1 has a 380px measured node -> next column starts at 380 + AUTO_ARRANGE_COLUMN_GAP.
  assert.equal(pos("o").x - pos("g").x, 380 + AUTO_ARRANGE_COLUMN_GAP);
  assert.equal(parseWorkflowDocV1(arranged.doc).ok, true);
});

test("editor ops reject duplicate ids, strip control characters in set-title, ignore non-finite nudges, and preserve redo on no-ops", () => {
  let session = createSession(base);

  // set-title strips disallowed control characters so autosave remains schema-valid.
  session = sessionReducer(session, { type: "op", op: { type: "set-title", title: "Hero\u0007 Shot\u0000" } });
  assert.equal(session.history.present.title, "Hero Shot");
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);

  // Undo creates a redo entry; a no-op or non-finite nudge must neither move nodes nor wipe the redo stack.
  session = sessionReducer(session, { type: "undo" });
  assert.equal(session.history.future.length, 1);
  const beforeNoop = session.history.present;
  session = sessionReducer(session, { type: "op", op: { type: "nudge-nodes", nodeIds: ["p"], dx: Number.NaN, dy: 12 } });
  assert.equal(session.history.present, beforeNoop);
  assert.equal(session.history.future.length, 1);
  session = sessionReducer(session, { type: "op", op: { type: "nudge-nodes", nodeIds: ["p"], dx: 0, dy: 0 } });
  assert.equal(session.history.present, beforeNoop);
  assert.equal(session.history.future.length, 1);

  // Duplicate IDs and invalid parentIds are refused cleanly.
  const dupNode = applyEditorOp(base, {
    type: "add-node",
    node: { id: "p", type: "prompt", position: { x: 10, y: 10 }, data: { text: "dup" } },
  });
  assert.equal(dupNode.ok, false);

  const missingParent = applyEditorOp(base, {
    type: "add-node",
    node: { id: "orphan", type: "prompt", parentId: "missing-group", position: { x: 10, y: 10 }, data: { text: "" } },
  });
  assert.equal(missingParent.ok, false);

  const dupGroup = applyEditorOp(base, {
    type: "group-nodes",
    groupId: "e1",
    nodeIds: ["p"],
  });
  assert.equal(dupGroup.ok, false);

  const dupSplit = applyEditorOp(base, {
    type: "split-edge",
    edgeId: "e1",
    node: { id: "p", type: "annotation", position: { x: 50, y: 50 }, data: { mode: "annotate" } },
    incomingEdgeId: "in-1",
    incomingPort: "source",
    outgoingEdgeId: "out-1",
    outgoingPort: "image",
  });
  assert.equal(dupSplit.ok, false);
});
