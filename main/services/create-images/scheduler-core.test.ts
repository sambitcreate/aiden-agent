import assert from "node:assert/strict";
import test from "node:test";
import type { OutputRef } from "../../../renderer/shared/images/run-types.js";
import type { WorkflowDocV1, WorkflowEdge, WorkflowNode } from "../../../renderer/shared/images/schema.js";
import { planDigest, planRun, runPlan, staleNodeIds, summarizeRunState, type PlanContext, type StepOutcome, type StepTransition } from "./scheduler-core.js";

const MODEL = { provider: "openrouter", id: "google/gemini-3.1-flash-image" };
const ref = (seed: string): OutputRef => ({ assetId: seed.repeat(64), width: 8, height: 8, mediaType: "image/png" });
const at = { x: 0, y: 0 };
const prompt = (id: string, text = `prompt ${id}`): WorkflowNode => ({ id, type: "prompt", position: at, data: { text } });
const generate = (id: string): WorkflowNode => ({ id, type: "generate-image", position: at, data: { model: MODEL, count: 1 } });
const input = (id: string, seed: string): WorkflowNode => ({ id, type: "image-input", position: at, data: { assetId: seed.repeat(64) } });
const output = (id: string): WorkflowNode => ({ id, type: "output", position: at, data: {} });
const edge = (source: string, sourcePort: string, target: string, targetPort: string): WorkflowEdge =>
  ({ id: `${source}-${target}-${targetPort}`, source, sourcePort, target, targetPort });
const doc = (nodes: WorkflowNode[], edges: WorkflowEdge[]): WorkflowDocV1 =>
  ({ schemaVersion: 1, id: "wf", title: "T", revision: 1, createdAt: 0, updatedAt: 0, nodes, edges, settings: { concurrency: 2 } });
const context = (overrides: Partial<PlanContext> = {}): PlanContext => ({
  priorOutputs: {},
  asset: (assetId) => ({ assetId, width: 8, height: 8, mediaType: "image/png" }),
  maxRequests: 4,
  ...overrides,
});

// p1 → g1 → o1, image i → g1 refs, p2 → g2, g1 → g2 refs, g2 → o2
const graph = doc(
  [prompt("p1"), input("i", "a"), generate("g1"), output("o1"), prompt("p2"), generate("g2"), output("o2")],
  [
    edge("p1", "text", "g1", "prompt"),
    edge("i", "image", "g1", "references"),
    edge("g1", "images", "o1", "images"),
    edge("p2", "text", "g2", "prompt"),
    edge("g1", "images", "g2", "references"),
    edge("g2", "images", "o2", "images"),
  ],
);

test("a run-all plan lists one request per Generate node with its references", () => {
  const result = planRun(graph, { kind: "all" }, context());
  assert.ok(result.ok);
  assert.deepEqual(result.plan.steps.map((step) => step.nodeId), ["p1", "i", "g1", "o1", "p2", "g2", "o2"]);
  assert.deepEqual(
    result.plan.requests.map((request) => [request.nodeId, request.provider, request.model, request.referenceCount, request.pendingReferenceCount]),
    // g2's reference comes from g1 (count: 1) in this same run.
    [["g1", "openrouter", MODEL.id, 1, 0], ["g2", "openrouter", MODEL.id, 1, 1]],
  );
  assert.deepEqual(result.plan.requests[0]?.knownReferences, [ref("a")]);
});

test("run from here runs the node and its descendants and seeds upstream Generate output", () => {
  const missing = planRun(graph, { kind: "from-node", nodeId: "g2" }, context());
  assert.deepEqual(missing.ok ? [] : missing.issues.map((issue) => [issue.code, issue.nodeId]), [["upstream_not_run", "g1"]]);

  const seeded = planRun(graph, { kind: "from-node", nodeId: "g2" }, context({ priorOutputs: { g1: [ref("b")] } }));
  assert.ok(seeded.ok);
  assert.deepEqual(seeded.plan.steps.map((step) => step.nodeId), ["p2", "g2", "o2"]);
  assert.deepEqual(seeded.plan.requests.map((request) => [request.nodeId, request.referenceCount, request.pendingReferenceCount]), [["g2", 1, 0]]);
  assert.deepEqual(seeded.plan.seeded.g1, { kind: "images", images: [ref("b")] });
});

test("node-only plans run one Generate node, and the cap counts each scope's own requests", () => {
  const missing = planRun(graph, { kind: "node-only", nodeId: "g2" }, context());
  assert.deepEqual(missing.ok ? [] : missing.issues.map((issue) => [issue.code, issue.nodeId]), [["upstream_not_run", "g1"]]);

  // Free upstream nodes are recomputed; nothing after g1 is planned.
  const first = planRun(graph, { kind: "node-only", nodeId: "g1" }, context());
  assert.ok(first.ok);
  assert.deepEqual(first.plan.steps.map((step) => step.nodeId), ["p1", "i", "g1"]);
  assert.deepEqual(first.plan.requests.map((request) => request.nodeId), ["g1"]);

  const alone = planRun(graph, { kind: "node-only", nodeId: "g2" }, context({ priorOutputs: { g1: [ref("b")] } }));
  assert.ok(alone.ok);
  assert.deepEqual(alone.plan.steps.map((step) => step.nodeId), ["p2", "g2"]);
  assert.deepEqual(alone.plan.seeded.g1, { kind: "images", images: [ref("b")] });
  // The same node run from here also carries its Output node.
  const fromHere = planRun(graph, { kind: "from-node", nodeId: "g2" }, context({ priorOutputs: { g1: [ref("b")] } }));
  assert.deepEqual(fromHere.ok ? fromHere.plan.steps.map((step) => step.nodeId) : [], ["p2", "g2", "o2"]);

  const notGenerate = planRun(graph, { kind: "node-only", nodeId: "o1" }, context());
  assert.deepEqual(notGenerate.ok ? [] : notGenerate.issues.map((issue) => [issue.code, issue.nodeId]), [["node_only_requires_generate", "o1"]]);
  const unknown = planRun(graph, { kind: "node-only", nodeId: "gone" }, context());
  assert.deepEqual(unknown.ok ? [] : unknown.issues.map((issue) => issue.code), ["unknown_scope"]);

  // Five Generate nodes in a chain: from the first that is 5 requests, on its own it is 1.
  const ids = ["a", "b", "c", "d", "e"];
  const chain = doc(
    [prompt("p"), ...ids.map((id) => generate(id))],
    [
      ...ids.map((id) => edge("p", "text", id, "prompt")),
      ...ids.slice(1).map((id, index) => edge(ids[index]!, "images", id, "references")),
    ],
  );
  const capped = planRun(chain, { kind: "from-node", nodeId: "a" }, context());
  assert.deepEqual(capped.ok ? [] : capped.issues.map((issue) => issue.code), ["request_cap"]);
  const single = planRun(chain, { kind: "node-only", nodeId: "a" }, context());
  assert.ok(single.ok);
  assert.equal(single.plan.requests.length, 1);
  const tail = planRun(chain, { kind: "from-node", nodeId: "c" }, context({ priorOutputs: { b: [ref("b")] } }));
  assert.ok(tail.ok);
  assert.equal(tail.plan.requests.length, 3);
});

test("references a model cannot take are plan issues on that node, before any consent", () => {
  const textOnly = context({ model: () => ({ acceptsReferences: false }) });
  const refused = planRun(graph, { kind: "node-only", nodeId: "g1" }, textOnly);
  assert.deepEqual(refused.ok ? [] : refused.issues.map((issue) => [issue.code, issue.nodeId]), [["references_unsupported", "g1"]]);
  // Without references a text-only model is fine.
  const plain = doc([prompt("p"), generate("g")], [edge("p", "text", "g", "prompt")]);
  assert.ok(planRun(plain, { kind: "all" }, textOnly).ok);

  // A single-image editor takes one reference, not two.
  const single = context({ model: () => ({ acceptsReferences: true, maxReferences: 1 }) });
  const one = doc([prompt("p"), input("i", "a"), generate("g")], [edge("p", "text", "g", "prompt"), edge("i", "image", "g", "references")]);
  assert.ok(planRun(one, { kind: "all" }, single).ok);
  const two = doc(
    [prompt("p"), input("i", "a"), input("j", "b"), generate("g")],
    [edge("p", "text", "g", "prompt"), edge("i", "image", "g", "references"), edge("j", "image", "g", "references")],
  );
  const tooMany = planRun(two, { kind: "all" }, single);
  assert.deepEqual(
    tooMany.ok ? [] : tooMany.issues.map((issue) => [issue.code, issue.nodeId, issue.message]),
    [["too_many_references", "g", "This step could receive up to 2 reference images. This model accepts at most 1 reference image."]],
  );
});

test("upstream Generate nodes in the same run count by their configured count (fixing chaining)", () => {
  const singleRefModel = context({ model: () => ({ acceptsReferences: true, maxReferences: 1 }) });
  // Generate A (count 1) -> Generate B (maxReferences: 1) now succeeds in a single run.
  const chained = doc(
    [prompt("p"), generate("first"), generate("second")],
    [edge("p", "text", "first", "prompt"), edge("p", "text", "second", "prompt"), edge("first", "images", "second", "references")],
  );
  const chainedPlan = planRun(chained, { kind: "all" }, singleRefModel);
  assert.ok(chainedPlan.ok);
  assert.deepEqual(chainedPlan.plan.requests.map((r) => [r.nodeId, r.referenceCount, r.pendingReferenceCount]), [["first", 0, 0], ["second", 1, 1]]);

  // Image Input + Generate A (count 1) -> Generate B succeeds with referenceCount = 2.
  const mixedNodes = [prompt("p"), { ...generate("first"), title: "Sketch" }, input("i", "a"), generate("second")];
  const mixedEdges = [
    edge("p", "text", "first", "prompt"),
    edge("p", "text", "second", "prompt"),
    edge("first", "images", "second", "references"),
    edge("i", "image", "second", "references"),
  ];
  const mixedPlan = planRun(doc(mixedNodes, mixedEdges), { kind: "all" }, context());
  assert.ok(mixedPlan.ok);
  assert.equal(mixedPlan.plan.requests[1]?.referenceCount, 2);

  // Two upstream Generate (count 1) -> Generate B succeeds with referenceCount = 2.
  const twoUp = doc(
    [prompt("p"), generate("g1"), generate("g2"), generate("g3")],
    [
      edge("p", "text", "g1", "prompt"),
      edge("p", "text", "g2", "prompt"),
      edge("p", "text", "g3", "prompt"),
      edge("g1", "images", "g3", "references"),
      edge("g2", "images", "g3", "references"),
    ],
  );
  const twoUpPlan = planRun(twoUp, { kind: "all" }, context());
  assert.ok(twoUpPlan.ok);
  assert.equal(twoUpPlan.plan.requests[2]?.referenceCount, 2);

  // When upstream Generate asks for count: 4 alongside 11 Image Inputs, total is 15 > 14 -> refused!
  const elevenInputs = Array.from({ length: 11 }, (_, idx) => input(`i${idx + 1}`, "a"));
  const batchNodes: WorkflowNode[] = [
    prompt("p"),
    { id: "first", type: "generate-image", position: at, title: "Sketch", data: { model: MODEL, count: 4 } },
    ...elevenInputs,
    generate("second"),
  ];
  const batchEdges = [
    edge("p", "text", "first", "prompt"),
    edge("p", "text", "second", "prompt"),
    edge("first", "images", "second", "references"),
    ...elevenInputs.map((node) => edge(node.id, "image", "second", "references")),
  ];
  const tooMany = planRun(doc(batchNodes, batchEdges), { kind: "all" }, context());
  assert.deepEqual(
    tooMany.ok ? [] : tooMany.issues.map((issue) => [issue.code, issue.nodeId]),
    [["too_many_references", "second"]],
  );
  assert.match(tooMany.ok ? "" : tooMany.issues[0]!.message, /15 reference images.*Sketch.*4 images/u);

  // 14 total references (10 Image Inputs + Generate count: 4) succeeds!
  const tenInputs = elevenInputs.slice(0, 10);
  const fourteenPlan = planRun(
    doc(
      [prompt("p"), batchNodes[1]!, ...tenInputs, generate("second")],
      [
        edge("p", "text", "first", "prompt"),
        edge("p", "text", "second", "prompt"),
        edge("first", "images", "second", "references"),
        ...tenInputs.map((node) => edge(node.id, "image", "second", "references")),
      ],
    ),
    { kind: "all" },
    context(),
  );
  assert.ok(fourteenPlan.ok);
  assert.equal(fourteenPlan.plan.requests[1]?.referenceCount, 14);

  // Once first has run, its real output is known and seeded instead.
  const seeded = planRun(doc(batchNodes, batchEdges), { kind: "node-only", nodeId: "second" }, context({ priorOutputs: { first: [ref("b")] } }));
  assert.deepEqual(seeded.ok ? seeded.plan.requests.map((request) => request.referenceCount) : [], [12]);
});

test("disconnected scratchpad nodes do not block run-all, missing seeded assets fail at plan time, and from-node on Output explains why", () => {
  const withScratchpad = doc(
    [
      prompt("p1"),
      generate("g1"),
      output("o1"),
      // Unconnected empty scratchpad nodes sitting on the canvas:
      { id: "scratch-p", type: "prompt", position: { x: 0, y: 0 }, data: { text: "" } },
      { id: "scratch-i", type: "image-input", position: { x: 0, y: 0 }, data: {} },
      output("scratch-o"),
    ],
    [edge("p1", "text", "g1", "prompt"), edge("g1", "images", "o1", "images")],
  );
  const planned = planRun(withScratchpad, { kind: "all" }, context());
  assert.ok(planned.ok);
  assert.deepEqual(planned.plan.steps.map((step) => step.nodeId), ["p1", "g1", "o1"]);

  // from-node on Output node returns an actionable message instead of "Add a Generate Image node".
  const onOutput = planRun(withScratchpad, { kind: "from-node", nodeId: "o1" }, context({ priorOutputs: { g1: [ref("a")] } }));
  assert.equal(onOutput.ok, false);
  assert.equal(onOutput.ok ? "" : onOutput.issues[0]?.code, "no_requests");
  assert.match(onOutput.ok ? "" : onOutput.issues[0]!.message, /Output nodes only display results/u);

  // Missing upstream seeded asset is caught during planRun before consent.
  const missingRef = ref("f");
  const missingSeed = planRun(
    graph,
    { kind: "from-node", nodeId: "g2" },
    context({ priorOutputs: { g1: [missingRef] }, asset: (id) => (id === missingRef.assetId ? undefined : ref("a")) }),
  );
  assert.deepEqual(missingSeed.ok ? [] : missingSeed.issues.map((issue) => [issue.code, issue.nodeId]), [["missing_asset", "g1"]]);
});

test("staleNodeIds detects edited prompts, swapped Image Inputs, and changed models or generation params via inputSignatures", async () => {
  const { computeGenerationInputSignature, extractGenerationParams } = await import("./scheduler-core.js");
  const all = { p1: 1, i: 2, g1: 3, o1: 4, p2: 5, g2: 6, o2: 7 };
  const g1Out = ref("c");
  const g2Out = ref("d");
  const sigG1 = computeGenerationInputSignature({
    prompt: "prompt p1",
    referenceAssetIds: [ref("a").assetId],
    model: MODEL,
    params: extractGenerationParams({ model: MODEL, count: 1 }),
  });
  const sigG2 = computeGenerationInputSignature({
    prompt: "prompt p2",
    referenceAssetIds: [g1Out.assetId],
    model: MODEL,
    params: extractGenerationParams({ model: MODEL, count: 1 }),
  });
  const opts = { inputSignatures: { g1: sigG1, g2: sigG2 }, latestOutputs: { g1: [g1Out], g2: [g2Out] } };
  assert.deepEqual(staleNodeIds(graph, all, opts), []);

  // Editing Prompt 1 marks g1 and all its descendants (o1, g2, o2) stale.
  const editedPrompt = structuredClone(graph);
  (editedPrompt.nodes[0] as any).data.text = "updated prompt";
  assert.deepEqual(staleNodeIds(editedPrompt, all, opts).sort(), ["g1", "g2", "o1", "o2"]);

  // Swapping Image Input marks g1 and descendants stale.
  const swappedInput = structuredClone(graph);
  (swappedInput.nodes[1] as any).data.assetId = "b".repeat(64);
  assert.deepEqual(staleNodeIds(swappedInput, all, opts).sort(), ["g1", "g2", "o1", "o2"]);

  // Changing g2's aspectRatio marks only g2 and o2 stale.
  const changedParam = structuredClone(graph);
  (changedParam.nodes[5] as any).data.aspectRatio = "16:9";
  assert.deepEqual(staleNodeIds(changedParam, all, opts).sort(), ["g2", "o2"]);
});

test("known references past 24 MiB or 100 megapixels in all are plan issues", () => {
  const two = doc(
    [prompt("p"), input("i", "a"), input("j", "b"), generate("g")],
    [edge("p", "text", "g", "prompt"), edge("i", "image", "g", "references"), edge("j", "image", "g", "references")],
  );
  const heavy = planRun(two, { kind: "all" }, context({ assetBytes: () => 13 * 1024 * 1024 }));
  assert.deepEqual(heavy.ok ? [] : heavy.issues.map((issue) => [issue.code, issue.nodeId]), [["reference_bytes", "g"]]);
  assert.match(heavy.ok ? "" : heavy.issues[0]!.message, /at most 24 MiB/u);
  const huge = planRun(two, { kind: "all" }, context({ asset: (assetId) => ({ assetId, width: 8_000, height: 8_000, mediaType: "image/png" }) }));
  assert.deepEqual(huge.ok ? [] : huge.issues.map((issue) => [issue.code, issue.nodeId]), [["reference_pixels", "g"]]);
  assert.match(huge.ok ? "" : huge.issues[0]!.message, /at most 100 megapixels/u);
  assert.ok(planRun(two, { kind: "all" }, context({ assetBytes: () => 12 * 1024 * 1024 })).ok, "exactly 24 MiB is allowed");
});

test("staleNodeIds hashes ALL Prompt List items so editing item 0 or 1 marks downstream nodes stale", async () => {
  const { computeGenerationInputSignature, extractGenerationParams } = await import("./scheduler-core.js");
  const listDoc = doc(
    [
      { id: "pl", type: "prompt-list", position: at, data: { items: ["Dawn light", "Noon sun", "Dusk glow"] } },
      generate("g1"),
      output("o1"),
    ],
    [edge("pl", "text", "g1", "prompt"), edge("g1", "images", "o1", "images")],
  );
  const sig = computeGenerationInputSignature({
    prompt: "",
    promptList: ["Dawn light", "Noon sun", "Dusk glow"],
    referenceAssetIds: [],
    model: MODEL,
    params: extractGenerationParams({ model: MODEL, count: 1 }),
  });
  const seq = { pl: 1, g1: 2, o1: 3 };
  const opts = { inputSignatures: { g1: sig }, latestOutputs: { g1: [ref("a")] } };
  assert.deepEqual(staleNodeIds(listDoc, seq, opts), []);

  // Editing item 0 (previously ignored!) must mark g1 and o1 stale.
  const editItem0 = structuredClone(listDoc);
  (editItem0.nodes[0] as Extract<WorkflowNode, { type: "prompt-list" }>).data.items[0] = "Morning mist";
  assert.deepEqual(staleNodeIds(editItem0, seq, opts).sort(), ["g1", "o1"]);

  // Editing item 1 (previously ignored!) must also mark g1 and o1 stale.
  const editItem1 = structuredClone(listDoc);
  (editItem1.nodes[0] as Extract<WorkflowNode, { type: "prompt-list" }>).data.items[1] = "High noon";
  assert.deepEqual(staleNodeIds(editItem1, seq, opts).sort(), ["g1", "o1"]);
});

test("locked groups skip executing their nodes during all/from-node runs and seed existing outputs downstream", () => {
  const lockedDoc = doc(
    [
      { id: "grp", type: "group", position: at, data: { label: "Frozen", locked: true } },
      { ...prompt("p1"), parentId: "grp" },
      { ...generate("g1"), parentId: "grp" },
      { ...output("o1"), parentId: "grp" },
      prompt("p2"),
      generate("g2"),
      output("o2"),
    ],
    [
      edge("p1", "text", "g1", "prompt"),
      edge("g1", "images", "o1", "images"),
      edge("p2", "text", "g2", "prompt"),
      edge("g1", "images", "g2", "references"),
      edge("g2", "images", "o2", "images"),
    ],
  );
  const g1Out = ref("c");
  const allPlan = planRun(lockedDoc, { kind: "all" }, context({ priorOutputs: { g1: [g1Out] } }));
  assert.ok(allPlan.ok);
  assert.deepEqual(allPlan.plan.steps.map((s) => s.nodeId), ["p2", "g2", "o2"]);
  assert.deepEqual(allPlan.plan.requests.map((r) => r.nodeId), ["g2"]);
  assert.deepEqual(allPlan.plan.seeded.g1, { kind: "images", images: [g1Out] });

  // from-node starting at locked g1 also skips g1/o1 and runs unlocked g2/o2 with seeded g1 output.
  const fromLocked = planRun(lockedDoc, { kind: "from-node", nodeId: "g1" }, context({ priorOutputs: { g1: [g1Out] } }));
  assert.ok(fromLocked.ok);
  assert.deepEqual(fromLocked.plan.steps.map((s) => s.nodeId), ["p2", "g2", "o2"]);
  assert.deepEqual(fromLocked.plan.seeded.g1, { kind: "images", images: [g1Out] });

  // Missing prior output on a locked upstream Generate node fails cleanly without spending.
  const noPrior = planRun(lockedDoc, { kind: "all" }, context());
  assert.deepEqual(noPrior.ok ? [] : noPrior.issues.map((i) => [i.code, i.nodeId]), [["upstream_not_run", "g1"]]);

  // Explicit node-only or group scope still lets the user run the locked node/group on demand.
  const explicitGroup = planRun(lockedDoc, { kind: "group", groupId: "grp" }, context());
  assert.ok(explicitGroup.ok);
  assert.deepEqual(explicitGroup.plan.requests.map((r) => r.nodeId), ["g1"]);

  // If every runnable node is inside a locked group, run-all refuses with no_requests.
  const allLocked = doc(
    [
      { id: "grp", type: "group", position: at, data: { label: "Frozen", locked: true } },
      { ...prompt("p1"), parentId: "grp" },
      { ...generate("g1"), parentId: "grp" },
    ],
    [edge("p1", "text", "g1", "prompt")],
  );
  const blocked = planRun(allLocked, { kind: "all" }, context());
  assert.equal(blocked.ok, false);
  assert.equal(blocked.ok ? "" : blocked.issues[0]?.code, "no_requests");
});

test("skipUnchanged skips Generate Image nodes whose signature matches and reuses their cached outputs downstream", async () => {
  const { computeGenerationInputSignature, extractGenerationParams } = await import("./scheduler-core.js");
  const g1Out = ref("c");
  const g2Out = ref("d");
  const sigG1 = computeGenerationInputSignature({
    prompt: "prompt p1",
    referenceAssetIds: [ref("a").assetId],
    model: MODEL,
    params: extractGenerationParams({ model: MODEL, count: 1 }),
  });
  const sigG2 = computeGenerationInputSignature({
    prompt: "prompt p2",
    referenceAssetIds: [g1Out.assetId],
    model: MODEL,
    params: extractGenerationParams({ model: MODEL, count: 1 }),
  });

  // Both g1 and g2 unchanged -> nothing left to run.
  const allCached = planRun(
    graph,
    { kind: "all" },
    context({
      skipUnchanged: true,
      priorOutputs: { g1: [g1Out], g2: [g2Out] },
      priorInputSignatures: { g1: sigG1, g2: sigG2 },
    }),
  );
  assert.equal(allCached.ok, false);
  assert.equal(allCached.ok ? "" : allCached.issues[0]?.code, "no_requests");
  assert.match(allCached.ok ? "" : allCached.issues[0]!.message, /up to date/u);

  // Edit prompt p2 only: g1 is skipped and seeded, only g2 + o2 run!
  const editedP2 = structuredClone(graph);
  (editedP2.nodes[4] as Extract<WorkflowNode, { type: "prompt" }>).data.text = "new prompt p2";
  const partialCache = planRun(
    editedP2,
    { kind: "all" },
    context({
      skipUnchanged: true,
      priorOutputs: { g1: [g1Out], g2: [g2Out] },
      priorInputSignatures: { g1: sigG1, g2: sigG2 },
    }),
  );
  assert.ok(partialCache.ok);
  assert.deepEqual(partialCache.plan.steps.map((s) => s.nodeId), ["p2", "g2", "o2"]);
  assert.deepEqual(partialCache.plan.requests.map((r) => r.nodeId), ["g2"]);
  assert.deepEqual(partialCache.plan.seeded.g1, { kind: "images", images: [g1Out] });

  // Edit prompt p1: g1 MUST run, and because g1 is changing, g2 MUST also run even though g2's static signature matched!
  const editedP1 = structuredClone(graph);
  (editedP1.nodes[0] as Extract<WorkflowNode, { type: "prompt" }>).data.text = "new prompt p1";
  const upstreamChanged = planRun(
    editedP1,
    { kind: "all" },
    context({
      skipUnchanged: true,
      priorOutputs: { g1: [g1Out], g2: [g2Out] },
      priorInputSignatures: { g1: sigG1, g2: sigG2 },
    }),
  );
  assert.ok(upstreamChanged.ok);
  assert.deepEqual(upstreamChanged.plan.requests.map((r) => r.nodeId), ["g1", "g2"]);
});

test("staleNodeIds marks outputs older than a newer upstream Generate result and ignores local nodes", () => {
  // Attempt row ids from one run-all, in plan order.
  const all = { p1: 1, i: 2, g1: 3, o1: 4, p2: 5, g2: 6, o2: 7 };
  assert.deepEqual(staleNodeIds(graph, all), []);
  // Node-only re-run of g1 (row 9): its Output, the node that takes its images as references, and that node's Output are out of date.
  assert.deepEqual(staleNodeIds(graph, { ...all, g1: 9 }).sort(), ["g2", "o1", "o2"]);
  // Free local nodes are recomputed by every run; that alone makes nothing stale.
  assert.deepEqual(staleNodeIds(graph, { ...all, p1: 10, i: 10 }), []);
  // A node that never produced an output is not stale, it just has not run.
  assert.deepEqual(staleNodeIds(graph, { p1: 1, i: 2, g1: 9 }), []);
  // Run from here: g1 and everything after it re-ran, so nothing is out of date.
  assert.deepEqual(staleNodeIds(graph, { ...all, g1: 9, o1: 10, g2: 11, o2: 12 }), []);
});

test("plans over the request cap, without requests, or with missing assets are refused", () => {
  const five = doc(
    [prompt("p"), ...["a", "b", "c", "d", "e"].map((id) => generate(id))],
    ["a", "b", "c", "d", "e"].map((id) => edge("p", "text", id, "prompt")),
  );
  const capped = planRun(five, { kind: "all" }, context());
  assert.deepEqual(capped.ok ? [] : capped.issues.map((issue) => issue.code), ["request_cap"]);
  assert.match(capped.ok ? "" : capped.issues[0]!.message, /5 image requests.*at most 4/u);

  const none = planRun(doc([prompt("p")], []), { kind: "all" }, context());
  assert.deepEqual(none.ok ? [] : none.issues.map((issue) => issue.code), ["no_requests"]);

  const gone = planRun(graph, { kind: "all" }, context({ asset: () => undefined }));
  assert.deepEqual(gone.ok ? [] : gone.issues.map((issue) => [issue.code, issue.nodeId]), [["missing_asset", "i"]]);
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => (resolve = done));
  return { promise, resolve };
}
const images = (seed: string): StepOutcome => ({ ok: true, value: { kind: "images", images: [ref(seed)] } });

test("dispatch honors the concurrency limit and resolves local nodes inline", async () => {
  const four = doc(
    [prompt("p"), ...["a", "b", "c", "d"].map((id) => generate(id))],
    ["a", "b", "c", "d"].map((id) => edge("p", "text", id, "prompt")),
  );
  const planned = planRun(four, { kind: "all" }, context());
  assert.ok(planned.ok);
  let running = 0;
  let peak = 0;
  const prompts: string[] = [];
  const states = await runPlan(planned.plan, {
    concurrency: 2,
    signal: new AbortController().signal,
    onSettled: () => undefined,
    executeProvider: async (step, inputs) => {
      prompts.push(inputs.prompt);
      running += 1;
      peak = Math.max(peak, running);
      await new Promise((resolve) => setImmediate(resolve));
      running -= 1;
      return images(step.nodeId);
    },
  });
  assert.equal(peak, 2);
  assert.deepEqual(prompts, ["prompt p", "prompt p", "prompt p", "prompt p"]);
  assert.deepEqual([...states.values()], ["succeeded", "succeeded", "succeeded", "succeeded", "succeeded"]);
  assert.equal(summarizeRunState(planned.plan, states, false), "succeeded");
});

test("a failure skips only its descendants and independent branches continue", async () => {
  const planned = planRun(graph, { kind: "all" }, context());
  assert.ok(planned.ok);
  const states = await runPlan(planned.plan, {
    concurrency: 2,
    signal: new AbortController().signal,
    onSettled: () => undefined,
    executeProvider: async (step) => (step.nodeId === "g1" ? { ok: false, state: "failed" } : images(step.nodeId)),
  });
  assert.deepEqual(Object.fromEntries(states), {
    p1: "succeeded", i: "succeeded", p2: "succeeded", g1: "failed", o1: "skipped", g2: "skipped", o2: "skipped",
  });
  assert.equal(summarizeRunState(planned.plan, states, false), "failed");
});

test("abort cancels steps that have not started and keeps a result that settles first", async () => {
  const two = doc(
    [prompt("p"), generate("a"), generate("b")],
    [edge("p", "text", "a", "prompt"), edge("p", "text", "b", "prompt")],
  );
  const planned = planRun(two, { kind: "all" }, context());
  assert.ok(planned.ok);
  const controller = new AbortController();
  const first = deferred<StepOutcome>();
  const called: string[] = [];
  const done = runPlan(planned.plan, {
    concurrency: 1,
    signal: controller.signal,
    onSettled: () => undefined,
    executeProvider: (step) => {
      called.push(step.nodeId);
      return first.promise;
    },
  });
  await new Promise((resolve) => setImmediate(resolve));
  controller.abort("user-cancel");
  first.resolve(images("a"));
  const states = await done;
  assert.deepEqual(called, ["a"]);
  assert.deepEqual(Object.fromEntries(states), { p: "succeeded", a: "succeeded", b: "cancelled" });
  assert.equal(summarizeRunState(planned.plan, states, true), "cancelled");
});

test("transitions are coalesced: each scheduler tick reports once", async () => {
  const small = doc(
    [prompt("p"), input("i", "a"), generate("g"), output("o")],
    [edge("p", "text", "g", "prompt"), edge("i", "image", "g", "references"), edge("g", "images", "o", "images")],
  );
  const planned = planRun(small, { kind: "all" }, context());
  assert.ok(planned.ok);
  const batches: StepTransition[][] = [];
  await runPlan(planned.plan, {
    concurrency: 2,
    signal: new AbortController().signal,
    onSettled: (transitions) => batches.push(transitions),
    executeProvider: async (step, inputs) => {
      assert.deepEqual(inputs.references, [ref("a")]);
      return images(step.nodeId);
    },
  });
  assert.deepEqual(
    batches.map((batch) => batch.map((transition) => [transition.nodeId, transition.state, transition.executed])),
    [
      [["p", "succeeded", false], ["i", "succeeded", false]],
      [["g", "succeeded", true], ["o", "succeeded", false]],
    ],
  );
  assert.deepEqual(batches[1]?.[1]?.value, { kind: "images", images: [ref("g")] });
});

test("concurrency is clamped to 1 through 4, so 0 never stalls a run and 9 never fans out", async () => {
  const ids = ["a", "b", "c", "d", "e", "f"];
  const wide = doc(
    [prompt("p"), ...ids.map((id) => generate(id))],
    ids.map((id) => edge("p", "text", id, "prompt")),
  );
  const planned = planRun(wide, { kind: "all" }, context({ maxRequests: 6 }));
  assert.ok(planned.ok);
  for (const [requested, expectedPeak] of [[0, 1], [9, 4], [Number.NaN, 2]] as const) {
    let running = 0;
    let peak = 0;
    const states = await runPlan(planned.plan, {
      concurrency: requested,
      signal: new AbortController().signal,
      onSettled: () => undefined,
      executeProvider: async (step) => {
        running += 1;
        peak = Math.max(peak, running);
        await new Promise((resolve) => setImmediate(resolve));
        running -= 1;
        return images(step.nodeId);
      },
    });
    assert.equal(peak, expectedPeak, `concurrency ${requested}`);
    assert.equal(summarizeRunState(planned.plan, states, false), "succeeded", `concurrency ${requested}`);
  }
});

test("a step whose executor throws settles as failed with the executor-fault code", async () => {
  const one = doc([prompt("p"), generate("g"), output("o")], [edge("p", "text", "g", "prompt"), edge("g", "images", "o", "images")]);
  const planned = planRun(one, { kind: "all" }, context());
  assert.ok(planned.ok);
  const transitions: StepTransition[] = [];
  await runPlan(planned.plan, {
    concurrency: 1,
    signal: new AbortController().signal,
    onSettled: (batch) => transitions.push(...batch),
    executeProvider: async () => {
      throw new Error("boom");
    },
  });
  const byNode = new Map(transitions.map((transition) => [transition.nodeId, transition]));
  assert.deepEqual([byNode.get("g")?.state, byNode.get("g")?.executed, byNode.get("g")?.errorCode], ["failed", false, "executor-fault"]);
  assert.deepEqual([byNode.get("o")?.state, byNode.get("o")?.errorCode], ["skipped", undefined]);
  assert.equal(byNode.get("p")?.errorCode, undefined);
});

test("the plan digest changes with the model, a reference asset or the scope, and an identical re-plan reproduces it", () => {
  const digest = (document: WorkflowDocV1, scope: Parameters<typeof planRun>[1] = { kind: "all" }) => {
    const planned = planRun(document, scope, context({ priorOutputs: { g1: [ref("b")] } }));
    assert.ok(planned.ok);
    return planDigest(planned.plan);
  };
  const base = digest(graph);
  assert.equal(digest(structuredClone(graph)), base);

  const otherModel = doc(
    graph.nodes.map((node): WorkflowNode =>
      node.id === "g2" ? { id: "g2", type: "generate-image", position: at, data: { model: { provider: "openrouter", id: "black-forest-labs/flux.2-pro" }, count: 1 } } : node),
    graph.edges,
  );
  const otherReference = doc(graph.nodes.map((node) => (node.id === "i" ? input("i", "c") : node)), graph.edges);
  const variants = [
    digest(otherModel),
    digest(otherReference),
    digest(graph, { kind: "from-node", nodeId: "g2" }),
    // Same steps and requests as run-all, so only the recorded scope tells them apart.
    digest(graph, { kind: "from-node", nodeId: "p1" }),
    digest(graph, { kind: "node-only", nodeId: "g2" }),
  ];
  assert.equal(new Set([base, ...variants]).size, variants.length + 1);
});

test("prompt-list fans out variants with ${var} interpolation and aggregates all outputs into Output", async () => {
  const workflow = doc(
    [
      { id: "vars", type: "prompt", title: "Art Style", position: at, data: { text: "subject=alpine peak\nwatercolor" } },
      { id: "pl", type: "prompt-list", position: at, data: { items: ["Dawn ${subject} in ${art_style}", "Dusk ${subject} in ${art_style}", ""] } },
      generate("g"),
      output("o"),
    ],
    [
      edge("vars", "text", "pl", "variables"),
      edge("pl", "text", "g", "prompt"),
      edge("g", "images", "o", "images"),
    ],
  );
  const planned = planRun(workflow, { kind: "all" }, context({ maxRequests: 32 }));
  assert.ok(planned.ok);
  assert.equal(planned.plan.requests.length, 2);
  assert.deepEqual(planned.plan.requests.map((r) => [r.nodeId, r.variant]), [["g", 0], ["g", 1]]);

  const receivedPrompts: string[] = [];
  const transitions: StepTransition[] = [];
  const states = await runPlan(planned.plan, {
    concurrency: 2,
    signal: new AbortController().signal,
    onSettled: (batch) => transitions.push(...batch),
    executeProvider: async (step, inputs) => {
      receivedPrompts.push(inputs.prompt);
      return { ok: true, value: { kind: "images", images: [ref(step.variant === 0 ? "1" : "2")] } };
    },
  });
  assert.equal(summarizeRunState(planned.plan, states, false), "succeeded");
  assert.deepEqual(receivedPrompts.sort(), [
    "Dawn alpine peak in subject=alpine peak\nwatercolor",
    "Dusk alpine peak in subject=alpine peak\nwatercolor",
  ]);
  const outputStep = transitions.find((item) => item.nodeId === "o");
  assert.equal(outputStep?.value?.kind, "images");
  if (outputStep?.value?.kind === "images") {
    assert.deepEqual(outputStep.value.images.map((item) => item.assetId), [ref("1").assetId, ref("2").assetId]);
  }
});

test("annotation uses annotatedAssetId when set and passes through source image when unset", async () => {
  const withBaked = doc(
    [
      prompt("p"),
      input("i", "a"),
      { id: "ann", type: "annotation", position: at, data: { annotatedAssetId: ref("b").assetId, mode: "annotate" } },
      generate("g"),
    ],
    [
      edge("p", "text", "g", "prompt"),
      edge("i", "image", "ann", "source"),
      edge("ann", "image", "g", "references"),
    ],
  );
  const plannedBaked = planRun(withBaked, { kind: "all" }, context());
  assert.ok(plannedBaked.ok);
  let capturedRefs: string[] = [];
  await runPlan(plannedBaked.plan, {
    concurrency: 1,
    signal: new AbortController().signal,
    onSettled: () => undefined,
    executeProvider: async (_step, inputs) => {
      capturedRefs = inputs.references.map((item) => item.assetId);
      return { ok: true, value: { kind: "images", images: [ref("c")] } };
    },
  });
  assert.deepEqual(capturedRefs, [ref("b").assetId]);

  const passthrough = doc(
    [
      prompt("p"),
      input("i", "a"),
      { id: "ann", type: "annotation", position: at, data: { mode: "annotate" } },
      generate("g"),
    ],
    [
      edge("p", "text", "g", "prompt"),
      edge("i", "image", "ann", "source"),
      edge("ann", "image", "g", "references"),
    ],
  );
  const plannedPass = planRun(passthrough, { kind: "all" }, context());
  assert.ok(plannedPass.ok);
  capturedRefs = [];
  await runPlan(plannedPass.plan, {
    concurrency: 1,
    signal: new AbortController().signal,
    onSettled: () => undefined,
    executeProvider: async (_step, inputs) => {
      capturedRefs = inputs.references.map((item) => item.assetId);
      return { ok: true, value: { kind: "images", images: [ref("c")] } };
    },
  });
  assert.deepEqual(capturedRefs, [ref("a").assetId]);
});

test("group scope executes only nodes inside the targeted group and seeds upstream outputs", () => {
  const workflow = doc(
    [
      { id: "grp-a", type: "group", position: at, data: { label: "Group A", color: "blue" } },
      { id: "grp-b", type: "group", position: at, data: { label: "Group B", color: "green" } },
      { ...prompt("p1", "one"), parentId: "grp-a" },
      { ...generate("g1"), parentId: "grp-a" },
      { ...output("o1"), parentId: "grp-a" },
      { ...prompt("p2", "two"), parentId: "grp-b" },
      { ...generate("g2"), parentId: "grp-b" },
      { ...output("o2"), parentId: "grp-b" },
    ],
    [
      edge("p1", "text", "g1", "prompt"),
      edge("g1", "images", "o1", "images"),
      edge("p2", "text", "g2", "prompt"),
      edge("g2", "images", "o2", "images"),
    ],
  );
  const planned = planRun(workflow, { kind: "group", groupId: "grp-a" }, context());
  assert.ok(planned.ok);
  assert.deepEqual(planned.plan.steps.map((step) => step.nodeId), ["p1", "g1", "o1"]);
  assert.deepEqual(planned.plan.requests.map((request) => request.nodeId), ["g1"]);

  const missingGroup = planRun(workflow, { kind: "group", groupId: "missing" }, context());
  assert.equal(missingGroup.ok, false);
});
