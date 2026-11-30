import assert from "node:assert/strict";
import test from "node:test";
import { parseWorkflowDocV1 } from "../../main/services/create-images/workflow-schema";
import type { CanvasKeyEvent } from "../canvas/canvas-keymap-core";
import { IMAGE_WORKFLOW_LIMITS, type WorkflowDocV1 } from "../shared/images/schema";
import {
  PASTE_STEP_OFFSET,
  buildDropNodeFragment,
  compatibleDropNodeOptions,
  compatibleEdgeInsertOptions,
  extractGraphFragment,
  fragmentOffsetToPosition,
  instantiateGraphFragment,
  resolveEditorCanvasKey,
  resolveNudgeDelta,
} from "./graph-fragment-core";
import { applyEditorOp, createSession, documentToSave, sessionReducer } from "./workflow-session-core";

const doc: WorkflowDocV1 = {
  schemaVersion: 1,
  id: "wf",
  title: "Editorial",
  revision: 1,
  createdAt: 0,
  updatedAt: 0,
  settings: { concurrency: 2 },
  nodes: [
    { id: "p1", type: "prompt", position: { x: 10, y: 20 }, data: { text: "golden hour portrait" } },
    { id: "g1", type: "generate-image", position: { x: 320, y: 20 }, data: { model: { provider: "openrouter", id: "google/gemini-3.1-flash-image" }, count: 1 } },
    { id: "o1", type: "output", position: { x: 640, y: 20 }, data: {} },
  ],
  edges: [
    { id: "e1", source: "p1", sourcePort: "text", target: "g1", targetPort: "prompt" },
    { id: "e2", source: "g1", sourcePort: "images", target: "o1", targetPort: "images" },
  ],
};

const keyEvent = (patch: Partial<CanvasKeyEvent>): CanvasKeyEvent => ({
  key: "",
  code: "",
  metaKey: false,
  ctrlKey: false,
  altKey: false,
  shiftKey: false,
  repeat: false,
  isComposing: false,
  ...patch,
});

test("copying and pasting selected nodes clones internal edges with fresh IDs and offset placement in one undo step", () => {
  assert.equal(extractGraphFragment(doc, new Set()), null);
  assert.equal(extractGraphFragment(doc, new Set(["e1"])), null);

  const fragment = extractGraphFragment(doc, new Set(["p1", "g1"]));
  assert.ok(fragment);
  assert.deepEqual(fragment.nodes.map((node) => node.id), ["p1", "g1"]);
  // Edge e2 points to unselected o1, so only internal edge e1 is included.
  assert.deepEqual(fragment.edges.map((edge) => edge.id), ["e1"]);

  let counter = 0;
  const pasted = instantiateGraphFragment(fragment, {
    offset: PASTE_STEP_OFFSET,
    nextId: () => `copy-${++counter}`,
  });
  assert.deepEqual(pasted.nodes.map((node) => node.id), ["copy-1", "copy-2"]);
  assert.deepEqual(pasted.nodes[0]?.position, { x: 42, y: 52 });
  assert.deepEqual(pasted.edges, [
    { id: "copy-3", source: "copy-1", sourcePort: "text", target: "copy-2", targetPort: "prompt" },
  ]);

  let session = createSession(doc);
  session = sessionReducer(session, { type: "op", op: { type: "add-fragment", nodes: pasted.nodes, edges: pasted.edges } });
  assert.equal(session.history.present.nodes.length, 5);
  assert.equal(session.history.present.edges.length, 3);
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);

  // One Undo removes the entire pasted fragment.
  assert.equal(sessionReducer(session, { type: "undo" }).history.present, doc);
});

test("drop-edge node compatibility lists only type-compatible nodes across all 9 node types and auto-wires in the right direction", () => {
  const fromPrompt = compatibleDropNodeOptions("prompt", "text", "source");
  assert.deepEqual(fromPrompt.map((option) => [option.nodeType, option.portId]), [
    ["prompt", "variables"],
    ["generate-image", "prompt"],
    ["llm-prompt", "prompt"],
    ["prompt-list", "variables"],
  ]);

  // Prompt List outputs text-list, which fans into generate-image.prompt but not strict text-only ports.
  const fromPromptList = compatibleDropNodeOptions("prompt-list", "text", "source");
  assert.deepEqual(fromPromptList.map((option) => [option.nodeType, option.portId]), [
    ["generate-image", "prompt"],
  ]);

  const fromImageInput = compatibleDropNodeOptions("image-input", "image", "source");
  assert.deepEqual(fromImageInput.map((option) => [option.nodeType, option.portId]), [
    ["generate-image", "references"],
    ["output", "images"],
    ["image-compare", "imageA"],
    ["image-compare", "imageB"],
    ["annotation", "source"],
    ["llm-prompt", "references"],
  ]);

  const fromGenerateImages = compatibleDropNodeOptions("generate-image", "images", "source");
  assert.deepEqual(fromGenerateImages.map((option) => [option.nodeType, option.portId]), [
    ["generate-image", "references"],
    ["output", "images"],
    ["image-compare", "imageA"],
    ["image-compare", "imageB"],
    ["annotation", "source"],
    ["llm-prompt", "references"],
  ]);

  const intoGenerateRefs = compatibleDropNodeOptions("generate-image", "references", "target");
  assert.deepEqual(intoGenerateRefs.map((option) => [option.nodeType, option.portId]), [
    ["image-input", "image"],
    ["generate-image", "images"],
    ["annotation", "image"],
  ]);

  const intoGeneratePrompt = compatibleDropNodeOptions("generate-image", "prompt", "target");
  assert.deepEqual(intoGeneratePrompt.map((option) => [option.nodeType, option.portId]), [
    ["prompt", "text"],
    ["llm-prompt", "text"],
    ["prompt-list", "text"],
  ]);

  // Building from source handle creates origin -> newNode.
  let idSeq = 0;
  const outFragment = buildDropNodeFragment(
    { nodeId: "g1", portId: "images", handleType: "source" },
    { nodeType: "image-compare", label: "Image Compare", portId: "imageA", portLabel: "Image A" },
    { x: 700, y: 200 },
    undefined,
    () => `drop-${++idSeq}`,
  );
  const appliedOut = applyEditorOp(doc, { type: "add-fragment", ...outFragment });
  assert.ok(appliedOut.ok);
  assert.equal(parseWorkflowDocV1(appliedOut.doc).ok, true);
  assert.equal(appliedOut.doc.edges[appliedOut.doc.edges.length - 1]?.source, "g1");
  assert.equal(appliedOut.doc.edges[appliedOut.doc.edges.length - 1]?.target, "drop-1");

  // Building from target handle creates newNode -> origin.
  const inFragment = buildDropNodeFragment(
    { nodeId: "g1", portId: "references", handleType: "target" },
    { nodeType: "annotation", label: "Annotation", portId: "image", portLabel: "Image" },
    { x: 40, y: 200 },
    undefined,
    () => `drop-${++idSeq}`,
  );
  const appliedIn = applyEditorOp(doc, { type: "add-fragment", ...inFragment });
  assert.ok(appliedIn.ok);
  assert.equal(parseWorkflowDocV1(appliedIn.doc).ok, true);
  assert.equal(appliedIn.doc.edges[appliedIn.doc.edges.length - 1]?.source, "drop-3");
  assert.equal(appliedIn.doc.edges[appliedIn.doc.edges.length - 1]?.target, "g1");
});

test("copying and pasting a fragment with all 5 new node types and a group remaps parentId cleanly", () => {
  const richDoc: WorkflowDocV1 = {
    ...doc,
    nodes: [
      { id: "grp", type: "group", position: { x: 10, y: 10 }, dimensions: { width: 560, height: 360 }, data: { label: "Stage", color: "blue" } },
      { id: "pl", type: "prompt-list", position: { x: 20, y: 50 }, parentId: "grp", data: { items: ["one", "two"] } },
      { id: "llm", type: "llm-prompt", position: { x: 100, y: 50 }, parentId: "grp", data: { preset: "expand", model: { provider: "openai", id: "gpt-4o-mini" } } },
      { id: "ann", type: "annotation", position: { x: 200, y: 50 }, data: { mode: "mask", strokesJson: "[]" } },
      { id: "cmp", type: "image-compare", position: { x: 300, y: 50 }, data: { mode: "side-by-side" } },
    ],
    edges: [],
  };
  const fragment = extractGraphFragment(richDoc, new Set(["grp", "pl", "llm", "ann", "cmp"]));
  assert.ok(fragment);
  let counter = 0;
  const pasted = instantiateGraphFragment(fragment, { offset: { x: 40, y: 40 }, nextId: () => `n-${++counter}` });
  const pastedGroup = pasted.nodes.find((n) => n.type === "group");
  const pastedList = pasted.nodes.find((n) => n.type === "prompt-list");
  assert.ok(pastedGroup && pastedList);
  assert.equal(pastedList.parentId, pastedGroup.id);
  // Child relative coordinates are preserved rather than double-offset.
  assert.deepEqual(pastedList.position, { x: 20, y: 50 });
  assert.deepEqual(pastedGroup.position, { x: 50, y: 50 });
  const applied = applyEditorOp(richDoc, { type: "add-fragment", ...pasted });
  assert.ok(applied.ok);
  assert.equal(parseWorkflowDocV1(applied.doc).ok, true);
});

test("editor keyboard shortcuts resolve undo, redo, copy and duplicate only outside editable inputs", () => {
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "z", code: "KeyZ", metaKey: true }), { editable: false }), "undo");
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "z", code: "KeyZ", ctrlKey: true }), { editable: false }), "undo");
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "z", code: "KeyZ", metaKey: true, shiftKey: true }), { editable: false }), "redo");
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "z", code: "KeyZ", ctrlKey: true, shiftKey: true }), { editable: false }), "redo");
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "y", code: "KeyY", ctrlKey: true }), { editable: false }), "redo");
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "c", code: "KeyC", metaKey: true }), { editable: false }), "copy");
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "d", code: "KeyD", ctrlKey: true }), { editable: false }), "duplicate");

  // Editable targets, viewer-open disabled state, IME, and Cmd/Ctrl+V never trigger.
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "z", code: "KeyZ", metaKey: true }), { editable: true }), null);
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "z", code: "KeyZ", metaKey: true }), { editable: false, disabled: true }), null);
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "z", code: "KeyZ", metaKey: true, isComposing: true }), { editable: false }), null);
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "v", code: "KeyV", metaKey: true }), { editable: false }), null);
});

test("clear-image clears an image-input asset and dimensions as one undoable step", () => {
  const withImage: WorkflowDocV1 = {
    ...doc,
    nodes: [
      {
        id: "img1",
        type: "image-input",
        position: { x: 0, y: 0 },
        dimensions: { width: 280, height: 260 },
        data: { assetId: "a".repeat(64) },
      },
    ],
    edges: [],
  };
  let session = createSession(withImage);
  session = sessionReducer(session, { type: "op", op: { type: "clear-image", nodeId: "img1" } });
  const cleared = session.history.present.nodes[0];
  assert.ok(cleared?.type === "image-input");
  assert.equal(cleared.data.assetId, undefined);
  assert.equal(cleared.dimensions, undefined);
  assert.equal(parseWorkflowDocV1(documentToSave(session)).ok, true);
  assert.deepEqual(sessionReducer(session, { type: "undo" }).history.present, withImage);
});

test("add-fragment enforces workflow node capacity limits", () => {
  const full: WorkflowDocV1 = {
    ...doc,
    nodes: Array.from({ length: IMAGE_WORKFLOW_LIMITS.maxNodes }, (_, index) => ({
      id: `n-${index}`,
      type: "prompt" as const,
      position: { x: index, y: 0 },
      data: { text: "" },
    })),
    edges: [],
  };
  const res = applyEditorOp(full, {
    type: "add-fragment",
    nodes: [{ id: "overflow", type: "prompt", position: { x: 0, y: 0 }, data: { text: "" } }],
    edges: [],
  });
  assert.equal(res.ok, false);
});

test("select-all and arrow-key nudge shortcuts respect editable state and Shift multiplier", () => {
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "a", code: "KeyA", metaKey: true }), { editable: false }), "select-all");
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "a", code: "KeyA", ctrlKey: true }), { editable: false }), "select-all");
  assert.equal(resolveEditorCanvasKey(keyEvent({ key: "a", code: "KeyA", metaKey: true }), { editable: true }), null);

  assert.deepEqual(resolveNudgeDelta(keyEvent({ key: "ArrowUp", code: "ArrowUp" }), { editable: false }), { dx: 0, dy: -12 });
  assert.deepEqual(resolveNudgeDelta(keyEvent({ key: "ArrowDown", code: "ArrowDown", shiftKey: true }), { editable: false }), { dx: 0, dy: 48 });
  assert.deepEqual(resolveNudgeDelta(keyEvent({ key: "ArrowLeft", code: "ArrowLeft" }), { editable: false }), { dx: -12, dy: 0 });
  assert.deepEqual(resolveNudgeDelta(keyEvent({ key: "ArrowRight", code: "ArrowRight", shiftKey: true }), { editable: false }), { dx: 48, dy: 0 });
  assert.equal(resolveNudgeDelta(keyEvent({ key: "ArrowRight", code: "ArrowRight" }), { editable: true }), null);
  assert.equal(resolveNudgeDelta(keyEvent({ key: "ArrowRight", code: "ArrowRight", metaKey: true }), { editable: false }), null);
});

test("fragmentOffsetToPosition anchors pastes at click coordinates and compatibleEdgeInsertOptions matches wire kinds", () => {
  const fragment = extractGraphFragment(doc, new Set(["p1", "g1"]))!;
  const offset = fragmentOffsetToPosition(fragment, { x: 500, y: 300 });
  let seq = 0;
  const pasted = instantiateGraphFragment(fragment, { offset, nextId: () => `at-${++seq}` });
  const minX = Math.min(...pasted.nodes.map((n) => n.position.x));
  const minY = Math.min(...pasted.nodes.map((n) => n.position.y));
  assert.deepEqual({ x: minX, y: minY }, { x: 500, y: 300 });

  const textEdge = doc.edges.find((e) => e.id === "e1")!;
  const imageEdge = doc.edges.find((e) => e.id === "e2")!;
  assert.deepEqual(
    compatibleEdgeInsertOptions(doc, textEdge).map((o) => o.nodeType),
    ["llm-prompt"],
  );
  assert.deepEqual(
    compatibleEdgeInsertOptions(doc, imageEdge).map((o) => o.nodeType),
    ["annotation"],
  );
});

test("copying or duplicating a child inside a group without selecting the group preserves absolute canvas coordinates", () => {
  const groupedDoc: WorkflowDocV1 = {
    ...doc,
    nodes: [
      { id: "grp", type: "group", position: { x: 1000, y: 800 }, dimensions: { width: 560, height: 360 }, data: { label: "Stage" } },
      { id: "child", type: "prompt", position: { x: 40, y: 60 }, parentId: "grp", data: { text: "inside" } },
    ],
    edges: [],
  };
  const fragment = extractGraphFragment(groupedDoc, new Set(["child"]));
  assert.ok(fragment);
  assert.equal(fragment.nodes[0]?.parentId, undefined);
  assert.deepEqual(fragment.nodes[0]?.position, { x: 1040, y: 860 });

  let seq = 0;
  const dup = instantiateGraphFragment(fragment, { offset: PASTE_STEP_OFFSET, nextId: () => `dup-${++seq}` });
  assert.equal(dup.nodes[0]?.parentId, undefined);
  assert.deepEqual(dup.nodes[0]?.position, { x: 1072, y: 892 });
  const applied = applyEditorOp(groupedDoc, { type: "add-fragment", ...dup });
  assert.ok(applied.ok);
  assert.equal(parseWorkflowDocV1(applied.doc).ok, true);
});
