import assert from "node:assert/strict";
import test from "node:test";
import { isImagePortCompatible, topologicalWorkflowOrder, validateWorkflowGraph } from "./ports.js";
import type { WorkflowDocV1, WorkflowEdge, WorkflowNode } from "./schema.js";

const prompt = (id: string, text = "A red bicycle"): WorkflowNode => ({ id, type: "prompt", position: { x: 0, y: 0 }, data: { text } });
const generate = (id: string, model = true): WorkflowNode => ({
  id, type: "generate-image", position: { x: 0, y: 0 },
  data: { count: 1, ...(model ? { model: { provider: "openrouter", id: "google/gemini-3.1-flash-image" } } : {}) },
});
const input = (id: string, assetId?: string): WorkflowNode => ({ id, type: "image-input", position: { x: 0, y: 0 }, data: assetId ? { assetId } : {} });
const output = (id: string): WorkflowNode => ({ id, type: "output", position: { x: 0, y: 0 }, data: {} });
const edge = (id: string, source: string, sourcePort: string, target: string, targetPort: string): WorkflowEdge =>
  ({ id, source, sourcePort, target, targetPort });
function doc(nodes: WorkflowNode[], edges: WorkflowEdge[]): WorkflowDocV1 {
  return { schemaVersion: 1, id: "wf", title: "Test", revision: 1, createdAt: 0, updatedAt: 0, nodes, edges, settings: { concurrency: 2 } };
}
const ASSET = "a".repeat(64);

test("typed ports accept an image into references and reject text there", () => {
  assert.equal(isImagePortCompatible("image", "images"), true);
  assert.equal(isImagePortCompatible("images", "images"), true);
  assert.equal(isImagePortCompatible("text", "images"), false);
  assert.equal(isImagePortCompatible("images", "image"), false);
  const issues = validateWorkflowGraph(
    doc([prompt("p"), generate("g")], [edge("e1", "p", "text", "g", "references")]),
  );
  assert.deepEqual(issues.map((issue) => issue.code), ["incompatible_port"]);
});

test("direction, unknown ports, duplicates and self loops are reported per edge", () => {
  const issues = validateWorkflowGraph(
    doc(
      [prompt("p"), generate("g"), output("o")],
      [
        edge("reverse", "g", "prompt", "o", "images"),
        edge("unknown", "p", "nope", "g", "prompt"),
        edge("ok", "p", "text", "g", "prompt"),
        edge("dup", "p", "text", "g", "prompt"),
        edge("self", "g", "images", "g", "references"),
      ],
    ),
  );
  assert.deepEqual(
    issues.map((issue) => [issue.edgeId, issue.code]),
    [["reverse", "invalid_direction"], ["unknown", "unknown_port"], ["dup", "duplicate_connection"], ["self", "self_loop"]],
  );
});

test("connection limits: one prompt, at most 14 references", () => {
  const refIndices = Array.from({ length: 15 }, (_, idx) => idx + 1);
  const nodes = [prompt("p1"), prompt("p2"), generate("g"), ...refIndices.map((n) => input(`i${n}`, ASSET))];
  const edges = [
    edge("p1", "p1", "text", "g", "prompt"),
    edge("p2", "p2", "text", "g", "prompt"),
    ...refIndices.map((n) => edge(`r${n}`, `i${n}`, "image", "g", "references")),
  ];
  const issues = validateWorkflowGraph(doc(nodes, edges));
  assert.deepEqual(issues.map((issue) => [issue.edgeId, issue.code]), [["p2", "connection_limit"], ["r15", "connection_limit"]]);
});

test("cycles are rejected and the order follows document order among ready nodes", () => {
  const cyclic = doc(
    [generate("a"), generate("b"), prompt("p")],
    [edge("e1", "a", "images", "b", "references"), edge("e2", "b", "images", "a", "references")],
  );
  assert.ok(validateWorkflowGraph(cyclic).some((issue) => issue.code === "cycle"));
  assert.deepEqual(topologicalWorkflowOrder(cyclic).order, []);

  const chain = doc(
    [output("o"), generate("g"), prompt("p2"), prompt("p1")],
    [edge("e1", "p1", "text", "g", "prompt"), edge("e2", "g", "images", "o", "images")],
  );
  assert.deepEqual(topologicalWorkflowOrder(chain).order, ["p2", "p1", "g", "o"]);
});

test("run validation reports missing inputs, prompt, asset and model only for the requested nodes", () => {
  const workflow = doc(
    [prompt("empty", "  "), generate("g", false), input("i"), output("o"), prompt("elsewhere", "")],
    [edge("e1", "empty", "text", "g", "prompt"), edge("e2", "i", "image", "g", "references")],
  );
  const all = validateWorkflowGraph(workflow, { forRun: true });
  assert.deepEqual(
    all.map((issue) => [issue.nodeId, issue.code]).sort(),
    [["elsewhere", "missing_prompt"], ["empty", "missing_prompt"], ["g", "missing_model"], ["i", "missing_asset"], ["o", "missing_required_input"]],
  );
  const scoped = validateWorkflowGraph(workflow, { forRun: true, nodeIds: new Set(["g", "empty"]) });
  assert.deepEqual(scoped.map((issue) => issue.nodeId).sort(), ["empty", "g"]);
  assert.deepEqual(validateWorkflowGraph(workflow), []);
});

test("Phase 2 node ports validate image-compare, annotation, llm-prompt, prompt-list, and group parenting", () => {
  const valid = doc(
    [
      { id: "grp", type: "group", position: { x: 0, y: 0 }, data: { label: "G", color: "blue" } },
      { id: "var", type: "prompt", parentId: "grp", position: { x: 0, y: 0 }, data: { text: "style=noir" } },
      { id: "pl", type: "prompt-list", parentId: "grp", position: { x: 0, y: 0 }, data: { items: ["${style} street"] } },
      { id: "i", type: "image-input", position: { x: 0, y: 0 }, data: { assetId: ASSET } },
      { id: "ann", type: "annotation", position: { x: 0, y: 0 }, data: { mode: "annotate" } },
      { id: "llm", type: "llm-prompt", position: { x: 0, y: 0 }, data: { preset: "expand" } },
      generate("g"),
      { id: "cmp", type: "image-compare", position: { x: 0, y: 0 }, data: { mode: "slider" } },
    ],
    [
      edge("e1", "var", "text", "pl", "variables"),
      edge("e2", "pl", "text", "g", "prompt"),
      edge("e3", "i", "image", "ann", "source"),
      edge("e4", "ann", "image", "g", "references"),
      edge("e5", "ann", "image", "cmp", "imageA"),
      edge("e6", "g", "images", "cmp", "imageB"),
      edge("e7", "var", "text", "llm", "prompt"),
    ],
  );
  assert.deepEqual(validateWorkflowGraph(valid, { forRun: true }), []);

  // Nested groups or dangling parentId must be rejected structurally.
  const nestedGroup = doc(
    [
      { id: "g1", type: "group", position: { x: 0, y: 0 }, data: {} },
      { id: "g2", type: "group", parentId: "g1", position: { x: 0, y: 0 }, data: {} },
      { id: "p", type: "prompt", parentId: "missing", position: { x: 0, y: 0 }, data: { text: "hi" } },
    ],
    [],
  );
  assert.deepEqual(
    validateWorkflowGraph(nestedGroup).map((issue) => [issue.nodeId, issue.code]),
    [["g2", "invalid_parent"], ["p", "invalid_parent"]],
  );
});
