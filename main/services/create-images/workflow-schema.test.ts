import assert from "node:assert/strict";
import test from "node:test";
import { workflowFromTemplate } from "../../../renderer/shared/images/templates.js";
import type { WorkflowDocV1 } from "../../../renderer/shared/images/schema.js";
import { parseWorkflowDocV1 } from "./workflow-schema.js";

function starter(): WorkflowDocV1 {
  let next = 0;
  return workflowFromTemplate({
    template: "starter",
    workflowId: "wf-1",
    now: 1_000,
    nextId: () => `id-${(next += 1)}`,
    model: { provider: "openrouter", id: "google/gemini-3.1-flash-image" },
  });
}

test("both templates produce documents the strict parser accepts unchanged", () => {
  const blank = workflowFromTemplate({ template: "blank", workflowId: "wf-0", now: 5, nextId: () => "x" });
  assert.deepEqual(parseWorkflowDocV1(blank), { ok: true, value: blank });
  const doc = starter();
  assert.deepEqual(parseWorkflowDocV1(doc), { ok: true, value: doc });
  assert.deepEqual(doc.nodes.map((node) => node.type), ["prompt", "generate-image", "output"]);
  assert.deepEqual(doc.settings, { concurrency: 2 });
  assert.equal(doc.revision, 1);
});

test("a starter without an available model leaves the Generate node unset", () => {
  const doc = workflowFromTemplate({ template: "starter", workflowId: "wf-2", now: 1, nextId: () => crypto.randomUUID() });
  const generate = doc.nodes.find((node) => node.type === "generate-image");
  assert.deepEqual(generate?.data, { count: 1 });
});

test("the parser rejects legacy fields, unknown keys and out-of-range values", () => {
  const mutations: Array<[string, (doc: any) => void]> = [
    ["schema version 5", (doc) => (doc.schemaVersion = 5)],
    ["unknown top-level key", (doc) => (doc.assetRefs = [])],
    ["legacy provider id", (doc) => (doc.nodes[1].data.providerId = "gemini")],
    ["count below 1", (doc) => (doc.nodes[1].data.count = 0)],
    ["count above 4", (doc) => (doc.nodes[1].data.count = 5)],
    ["non-integer count", (doc) => (doc.nodes[1].data.count = 1.5)],
    ["blank aspectRatio", (doc) => (doc.nodes[1].data.aspectRatio = "   ")],
    ["oversized aspectRatio", (doc) => (doc.nodes[1].data.aspectRatio = "1".repeat(33))],
    ["negative seed", (doc) => (doc.nodes[1].data.seed = -1)],
    ["seed above uint32", (doc) => (doc.nodes[1].data.seed = 4_294_967_296)],
    ["guidanceScale above max", (doc) => (doc.nodes[1].data.guidanceScale = 51)],
    ["steps below min", (doc) => (doc.nodes[1].data.steps = 0)],
    ["steps above max", (doc) => (doc.nodes[1].data.steps = 151)],
    ["unsupported outputFormat", (doc) => (doc.nodes[1].data.outputFormat = "gif")],
    ["negativePrompt over 16 KiB", (doc) => (doc.nodes[1].data.negativePrompt = "x".repeat(16 * 1024 + 1))],
    ["concurrency 5", (doc) => (doc.settings.concurrency = 5)],
    ["concurrency 0", (doc) => (doc.settings.concurrency = 0)],
    ["non-finite position", (doc) => (doc.nodes[0].position.x = Number.POSITIVE_INFINITY)],
    ["prompt over 16 KiB", (doc) => (doc.nodes[0].data.text = "é".repeat(8 * 1024 + 1))],
    ["non-hex asset id", (doc) => doc.nodes.push({ id: "in", type: "image-input", position: { x: 0, y: 0 }, data: { assetId: "../x" } })],
    ["duplicate node id", (doc) => doc.nodes.push({ ...doc.nodes[0] })],
    ["unknown node type", (doc) => (doc.nodes[2].type = "output-gallery")],
    ["node comment", (doc) => (doc.nodes[0].comment = { text: "hi" })],
    ["edge breakpoint", (doc) => (doc.edges[0].breakpoint = true)],
    ["negative revision", (doc) => (doc.revision = 0)],
    ["empty title", (doc) => (doc.title = "   ")],
    ["model with extra key", (doc) => (doc.nodes[1].data.model.label = "x")],
    ["duplicate edge id", (doc) => (doc.edges[1].id = doc.edges[0].id)],
    ["edge id that collides with a node id", (doc) => (doc.edges[0].id = doc.nodes[0].id)],
    ["edge id with a path separator", (doc) => (doc.edges[0].id = "../edge")],
    ["empty edge id", (doc) => (doc.edges[0].id = "")],
    ["edge port with uppercase letters", (doc) => (doc.edges[0].sourcePort = "Image")],
    ["edge port with a path separator", (doc) => (doc.edges[0].targetPort = "a/b")],
    ["edge port over 32 characters", (doc) => (doc.edges[0].targetPort = "a".repeat(33))],
    ["non-string edge port", (doc) => (doc.edges[0].sourcePort = 3)],
    ["node width below the minimum", (doc) => (doc.nodes[0].dimensions = { width: 119, height: 200 })],
    ["node height above the maximum", (doc) => (doc.nodes[0].dimensions = { width: 200, height: 1_601 })],
    ["non-finite node width", (doc) => (doc.nodes[0].dimensions = { width: Number.NaN, height: 200 })],
    ["node dimensions with an extra key", (doc) => (doc.nodes[0].dimensions = { width: 200, height: 200, depth: 1 })],
    ["viewport zoom below the minimum", (doc) => (doc.viewport = { x: 0, y: 0, zoom: 0.05 })],
    ["viewport zoom above the maximum", (doc) => (doc.viewport = { x: 0, y: 0, zoom: 4.5 })],
    ["viewport position out of range", (doc) => (doc.viewport = { x: 1_000_001, y: 0, zoom: 1 })],
    ["viewport missing zoom", (doc) => (doc.viewport = { x: 0, y: 0 })],
    ["viewport with an extra key", (doc) => (doc.viewport = { x: 0, y: 0, zoom: 1, rotation: 90 })],
    ["viewport that is not an object", (doc) => (doc.viewport = "1,1,1")],
    ["control character in the workflow title", (doc) => (doc.title = "Bike\u0007s")],
    ["NUL in the workflow title", (doc) => (doc.title = "A\u0000B")],
    ["control character in a node title", (doc) => (doc.nodes[0].title = "Line\u001b[31m")],
    ["control character in an Image Input label", (doc) => doc.nodes.push({ id: "in", type: "image-input", position: { x: 0, y: 0 }, data: { label: "a\u007fb" } })],
    ["control character in an Output label", (doc) => (doc.nodes[2].data.label = "x\u0001")],
    ["title over 120 characters", (doc) => (doc.title = "t".repeat(121))],
  ];
  for (const [label, mutate] of mutations) {
    const doc = structuredClone(starter()) as any;
    mutate(doc);
    const result = parseWorkflowDocV1(doc);
    assert.equal(result.ok, false, label);
  }
});

test("ids that name an Object.prototype member are refused for the workflow, nodes and edges", () => {
  const reserved = Object.getOwnPropertyNames(Object.prototype);
  assert.ok(reserved.includes("constructor") && reserved.includes("__proto__"));
  for (const name of reserved) {
    const asWorkflow = structuredClone(starter()) as any;
    asWorkflow.id = name;
    assert.equal(parseWorkflowDocV1(asWorkflow).ok, false, `workflow ${name}`);
    const asNode = structuredClone(starter()) as any;
    const output = asNode.nodes[2];
    for (const edge of asNode.edges) if (edge.target === output.id) edge.target = name;
    output.id = name;
    assert.equal(parseWorkflowDocV1(asNode).ok, false, `node ${name}`);
    const asEdge = structuredClone(starter()) as any;
    asEdge.edges[0].id = name;
    assert.equal(parseWorkflowDocV1(asEdge).ok, false, `edge ${name}`);
  }
  // Only the exact names are reserved.
  const near = structuredClone(starter()) as any;
  for (const edge of near.edges) if (edge.target === near.nodes[2].id) edge.target = "constructor-2";
  near.nodes[2].id = "constructor-2";
  near.id = "tostring-ify";
  assert.equal(parseWorkflowDocV1(near).ok, true);
});

test("ids are lowercase: an uppercase workflow, node or edge id is refused", () => {
  const upperWorkflow = structuredClone(starter()) as any;
  upperWorkflow.id = "WF-1";
  assert.equal(parseWorkflowDocV1(upperWorkflow).ok, false, "workflow");
  const upperNode = structuredClone(starter()) as any;
  const output = upperNode.nodes[2];
  for (const edge of upperNode.edges) if (edge.target === output.id) edge.target = "Out";
  output.id = "Out";
  assert.equal(parseWorkflowDocV1(upperNode).ok, false, "node");
  const upperEdge = structuredClone(starter()) as any;
  upperEdge.edges[0].id = "E0";
  assert.equal(parseWorkflowDocV1(upperEdge).ok, false, "edge");
  const generated = structuredClone(starter()) as any;
  generated.id = crypto.randomUUID();
  assert.equal(parseWorkflowDocV1(generated).ok, true, "a generated id is lowercase");
});

test("the parser enforces node, edge and document size caps", () => {
  const doc = starter() as any;
  doc.nodes = Array.from({ length: 501 }, (_, index) => ({ id: `p${index}`, type: "prompt", position: { x: 0, y: 0 }, data: { text: "" } }));
  doc.edges = [];
  assert.equal(parseWorkflowDocV1(doc).ok, false);
  // 200 nodes × 15 KiB prompts exceeds the 2 MiB document cap while each prompt is legal.
  doc.nodes = Array.from({ length: 200 }, (_, index) => ({ id: `p${index}`, type: "prompt", position: { x: 0, y: 0 }, data: { text: "x".repeat(15 * 1024) } }));
  const result = parseWorkflowDocV1(doc);
  assert.equal(result.ok, false);
  assert.match(result.ok ? "" : result.issues.join(" "), /2 MiB/u);
});

test("the parser caps connections at 2,000", () => {
  const doc = starter() as any;
  const edge = (index: number) => ({ id: `e${index}`, source: doc.nodes[0].id, sourcePort: "text", target: doc.nodes[1].id, targetPort: "prompt" });
  doc.edges = Array.from({ length: 2_000 }, (_, index) => edge(index));
  assert.equal(parseWorkflowDocV1(doc).ok, true, "2,000 connections is the allowed maximum");
  doc.edges.push(edge(2_000));
  const result = parseWorkflowDocV1(doc);
  assert.equal(result.ok, false);
  assert.match(result.ok ? "" : result.issues.join(" "), /2,000 connections/u);
});

test("generate-image nodes accept count 1..4, full generation params, and Google/OpenAI providers", () => {
  const full = structuredClone(starter());
  full.nodes[1] = {
    id: full.nodes[1]!.id,
    type: "generate-image",
    position: { x: 100, y: 100 },
    data: {
      model: { provider: "google", id: "gemini-2.5-flash-image" },
      count: 4,
      aspectRatio: "16:9",
      resolution: "2K",
      seed: 42,
      negativePrompt: "blurry, watermark",
      guidanceScale: 7.5,
      steps: 30,
      outputFormat: "webp",
      quality: "high",
    },
  };
  assert.deepEqual(parseWorkflowDocV1(full), { ok: true, value: full });

  // Omitting count defaults to 1 for backward/forward flexibility, and openai provider is accepted.
  const minimal = structuredClone(starter()) as any;
  minimal.nodes[1].data = { model: { provider: "openai", id: "gpt-image-1" } };
  const parsed = parseWorkflowDocV1(minimal);
  assert.equal(parsed.ok, true);
  if (parsed.ok) {
    assert.deepEqual(parsed.value.nodes[1]?.data, { model: { provider: "openai", id: "gpt-image-1" }, count: 1 });
  }
});

test("the parser rejects input that is not a document object", () => {
  for (const [label, input] of [
    ["null", null],
    ["undefined", undefined],
    ["a number", 7],
    ["a string", JSON.stringify(starter())],
    ["an array", [starter()]],
    ["an empty object", {}],
  ] as const) {
    assert.equal(parseWorkflowDocV1(input).ok, false, label);
  }
});

test("schema v1 strictly validates all 5 Phase 2 node types, parentId, and imageA/imageB ports", () => {
  const asset = "a".repeat(64);
  const full = {
    schemaVersion: 1 as const,
    id: "phase2-wf",
    title: "Phase 2 Nodes",
    revision: 1,
    createdAt: 100,
    updatedAt: 100,
    settings: { concurrency: 2 },
    nodes: [
      { id: "grp-1", type: "group" as const, position: { x: 0, y: 0 }, dimensions: { width: 2_400, height: 1_200 }, data: { label: "Stage", color: "purple" as const, collapsed: false, locked: true } },
      { id: "p-1", type: "prompt" as const, parentId: "grp-1", position: { x: 20, y: 20 }, data: { text: "subject=${topic}" } },
      { id: "pl-1", type: "prompt-list" as const, parentId: "grp-1", position: { x: 20, y: 180 }, data: { items: ["Dawn ${topic}", "Dusk ${topic}"], label: "Batch" } },
      { id: "llm-1", type: "llm-prompt" as const, position: { x: 280, y: 20 }, data: { preset: "expand" as const, systemPrompt: "Add lighting", model: { provider: "openai", id: "gpt-4.1-mini" }, lastOutput: "Warm dusk" } },
      { id: "ann-1", type: "annotation" as const, position: { x: 280, y: 200 }, data: { label: "Mask", annotatedAssetId: asset, strokesJson: "[]", mode: "mask" as const } },
      { id: "g-1", type: "generate-image" as const, position: { x: 560, y: 80 }, data: { model: { provider: "openrouter", id: "google/gemini-3.1-flash-image" }, count: 1 as const } },
      { id: "cmp-1", type: "image-compare" as const, position: { x: 860, y: 80 }, data: { label: "A/B", mode: "slider" as const } },
    ],
    edges: [
      { id: "e-1", source: "p-1", sourcePort: "text", target: "pl-1", targetPort: "variables" },
      { id: "e-2", source: "pl-1", sourcePort: "text", target: "g-1", targetPort: "prompt" },
      { id: "e-3", source: "ann-1", sourcePort: "image", target: "g-1", targetPort: "references" },
      { id: "e-4", source: "ann-1", sourcePort: "image", target: "cmp-1", targetPort: "imageA" },
      { id: "e-5", source: "g-1", sourcePort: "images", target: "cmp-1", targetPort: "imageB" },
    ],
  };
  assert.deepEqual(parseWorkflowDocV1(full), { ok: true, value: full });

  // Prompt list bounds: empty array, > 16 items, or > 4 KiB item must fail.
  const emptyList = structuredClone(full);
  (emptyList.nodes[2] as { data: { items: string[] } }).data.items = [];
  assert.equal(parseWorkflowDocV1(emptyList).ok, false);

  const tooManyItems = structuredClone(full);
  (tooManyItems.nodes[2] as { data: { items: string[] } }).data.items = Array.from({ length: 17 }, (_, i) => `p${i}`);
  assert.equal(parseWorkflowDocV1(tooManyItems).ok, false);

  const hugeItem = structuredClone(full);
  (hugeItem.nodes[2] as { data: { items: string[] } }).data.items = ["x".repeat(4 * 1024 + 1)];
  assert.equal(parseWorkflowDocV1(hugeItem).ok, false);

  // Unknown group color or compare mode must fail.
  const badColor = structuredClone(full);
  (badColor.nodes[0] as { data: { color: string } }).data.color = "crimson";
  assert.equal(parseWorkflowDocV1(badColor).ok, false);

  const badMode = structuredClone(full);
  (badMode.nodes[6] as { data: { mode: string } }).data.mode = "overlay";
  assert.equal(parseWorkflowDocV1(badMode).ok, false);

  const badLocked = structuredClone(full);
  (badLocked.nodes[0] as { data: { locked: unknown } }).data.locked = "yes";
  assert.equal(parseWorkflowDocV1(badLocked).ok, false);
});
