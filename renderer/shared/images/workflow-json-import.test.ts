import assert from "node:assert/strict";
import test from "node:test";
import { parseWorkflowDocV1 } from "../../../main/services/create-images/workflow-schema.js";
import { parseAnnotationStrokes } from "../../images/nodes/annotation-canvas-core.js";
import { CURATED_FAL_IMAGE_MODELS, CURATED_REPLICATE_IMAGE_MODELS } from "../image-generation/catalog.js";
import { convertExternalWorkflowJson, mapExternalImageModel } from "./workflow-json-import.js";
import { validateWorkflowGraph } from "./ports.js";
import { IMAGE_WORKFLOW_TEMPLATES, WORKFLOW_TEMPLATES, workflowFromTemplate } from "./templates.js";

const TINY_PNG_BASE64 =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";

test("mapExternalImageModel maps common external model identifiers, selectedModel objects, curated FLUX aliases, and Replicate/fal owners", () => {
  assert.deepEqual(mapExternalImageModel("nano-banana"), { provider: "google", id: "gemini-2.5-flash-image" });
  assert.deepEqual(mapExternalImageModel("gemini-2.5-flash-image"), { provider: "google", id: "gemini-2.5-flash-image" });
  assert.deepEqual(mapExternalImageModel("nano-banana-pro"), { provider: "google", id: "gemini-3-pro-image-preview" });
  assert.deepEqual(mapExternalImageModel("nano-banana-2"), { provider: "openrouter", id: "google/gemini-3.1-flash-image" });
  assert.deepEqual(mapExternalImageModel("gpt-image-1"), { provider: "openai", id: "gpt-image-1" });

  // FLUX aliases must resolve to real curated models in catalog.ts.
  const curatedFal = new Set(CURATED_FAL_IMAGE_MODELS.map((m) => m.id));
  const curatedReplicate = new Set(CURATED_REPLICATE_IMAGE_MODELS.map((m) => m.id));
  for (const alias of ["flux-pro", "flux-1.1-pro", "flux-dev", "flux-schnell"]) {
    const mapped = mapExternalImageModel(alias);
    assert.ok(mapped, `expected ${alias} to map`);
    const inCatalog =
      mapped.provider === "fal"
        ? curatedFal.has(mapped.id)
        : mapped.provider === "replicate"
          ? curatedReplicate.has(mapped.id)
          : false;
    assert.equal(inCatalog, true, `expected ${alias} -> ${mapped.provider}:${mapped.id} to exist in curated catalog`);
  }

  // External workflow selectedModel objects (`{ provider, modelId, displayName }`).
  assert.deepEqual(
    mapExternalImageModel({ provider: "fal", modelId: "fal-ai/flux-2-pro", displayName: "FLUX.2 Pro" }),
    { provider: "fal", id: "fal-ai/flux-2-pro" },
  );
  assert.deepEqual(
    mapExternalImageModel({ provider: "gemini", modelId: "nano-banana-pro", displayName: "Nano Banana Pro" }),
    { provider: "google", id: "gemini-3-pro-image-preview" },
  );
  assert.deepEqual(
    mapExternalImageModel({ provider: "replicate", modelId: "bytedance/seedream-5-pro", displayName: "Seedream 5 Pro" }),
    { provider: "replicate", id: "bytedance/seedream-5-pro" },
  );

  // Expanded Replicate & fal owner prefixes.
  assert.deepEqual(mapExternalImageModel("black-forest-labs/flux-1.1-pro-ultra"), { provider: "replicate", id: "black-forest-labs/flux-1.1-pro-ultra" });
  assert.deepEqual(mapExternalImageModel("bytedance/seedream-5-pro"), { provider: "replicate", id: "bytedance/seedream-5-pro" });
  assert.deepEqual(mapExternalImageModel("qwen/qwen-image-2-pro"), { provider: "replicate", id: "qwen/qwen-image-2-pro" });
  assert.deepEqual(mapExternalImageModel("luma/photon"), { provider: "replicate", id: "luma/photon" });
  assert.deepEqual(mapExternalImageModel("minimax/image-01"), { provider: "replicate", id: "minimax/image-01" });
  assert.deepEqual(mapExternalImageModel("bria/fibo"), { provider: "replicate", id: "bria/fibo" });
  assert.deepEqual(mapExternalImageModel("xai/grok-imagine-image-2"), { provider: "replicate", id: "xai/grok-imagine-image-2" });
  assert.deepEqual(mapExternalImageModel("ideogram-ai/ideogram-4-5"), { provider: "replicate", id: "ideogram-ai/ideogram-4-5" });
  assert.deepEqual(mapExternalImageModel("recraft-ai/recraft-v4.1-pro"), { provider: "replicate", id: "recraft-ai/recraft-v4.1-pro" });
  assert.deepEqual(mapExternalImageModel("google/imagen-4-ultra"), { provider: "replicate", id: "google/imagen-4-ultra" });
  assert.deepEqual(mapExternalImageModel("google/nano-banana-pro"), { provider: "replicate", id: "google/nano-banana-pro" });
  assert.deepEqual(mapExternalImageModel("bytedance/seedream/v5/pro/text-to-image"), { provider: "fal", id: "bytedance/seedream/v5/pro/text-to-image" });
  assert.deepEqual(mapExternalImageModel("blackforestlabs/flux-3/text-to-image"), { provider: "fal", id: "blackforestlabs/flux-3/text-to-image" });
  assert.equal(mapExternalImageModel("totally-unknown-model"), undefined);
});

test("convertExternalWorkflowJson converts all supported node types, embedded data URLs, groups, and edges cleanly", () => {
  const raw = {
    name: "Editorial Studio",
    viewport: { x: 40, y: -20, zoom: 1.25 },
    groups: [
      { id: "grp-1", title: "Drafting", color: "blue", position: { x: 0, y: 0 }, size: { width: 900, height: 500 } },
    ],
    nodes: [
      { id: "p-1", type: "prompt", groupId: "grp-1", position: { x: 20, y: 40 }, data: { prompt: "Moody studio shot" } },
      { id: "llm-1", type: "llmGenerate", groupId: "grp-1", position: { x: 260, y: 40 }, data: { systemPrompt: "Add lens details", preset: "photorealistic" } },
      {
        id: "img-1",
        type: "imageInput",
        position: { x: 20, y: 260 },
        data: { image: `data:image/png;base64,${TINY_PNG_BASE64}`, filename: "ref.png" },
      },
      {
        id: "img-ext",
        type: "imageInput",
        position: { x: 20, y: 460 },
        data: { imageUrl: "https://example.invalid/photo.png", label: "External" },
      },
      { id: "ann-1", type: "annotation", position: { x: 260, y: 260 }, data: { mode: "mask", strokesJson: "[]" } },
      {
        id: "gen-1",
        type: "nanoBanana",
        position: { x: 540, y: 120 },
        data: { model: "nano-banana-pro", aspectRatio: "16:9", resolution: "2K", count: 2, seed: 42 },
      },
      {
        id: "gen-2",
        type: "imageGen",
        position: { x: 540, y: 360 },
        data: { model: "unknown-vendor-v9", count: 1 },
      },
      { id: "out-1", type: "outputGallery", position: { x: 860, y: 120 }, data: { label: "Final" } },
      { id: "cmp-1", type: "imageCompare", position: { x: 860, y: 360 }, data: { mode: "side-by-side" } },
      { id: "list-1", type: "promptList", position: { x: 20, y: 660 }, data: { items: ["Dawn", "Dusk"] } },
      { id: "vid-1", type: "videoGen", position: { x: 1000, y: 600 }, data: { title: "Veo Clip" } },
    ],
    edges: [
      { id: "e1", source: "p-1", sourceHandle: "text", target: "llm-1", targetHandle: "prompt" },
      { id: "e2", source: "llm-1", target: "gen-1", targetHandle: "prompt" },
      { id: "e3", source: "img-1", target: "ann-1", targetHandle: "source" },
      { id: "e4", source: "ann-1", target: "gen-1", targetHandle: "references" },
      { id: "e5", source: "gen-1", target: "out-1" },
      { id: "e6", source: "gen-1", target: "cmp-1", targetHandle: "imageA" },
      { id: "e7", source: "gen-2", target: "cmp-1", targetHandle: "imageB" },
      { id: "e8", source: "list-1", target: "gen-2" },
      // Edge to skipped unsupported node must be dropped cleanly.
      { id: "e9", source: "gen-1", target: "vid-1" },
    ],
  };

  const result = convertExternalWorkflowJson(raw, {
    defaultModel: { provider: "openrouter", id: "google/gemini-3.1-flash-image" },
  });
  assert.equal(result.ok, true);
  if (!result.ok) return;

  assert.equal(result.document.title, "Editorial Studio");
  assert.deepEqual(result.document.viewport, { x: 40, y: -20, zoom: 1.25 });

  // Unsupported videoGen was skipped with a warning; external image URL and unknown model also warned.
  assert.ok(result.warnings.some((warning) => warning.includes("videoGen")));
  assert.ok(result.warnings.some((warning) => warning.includes("External")));
  assert.ok(result.warnings.some((warning) => warning.includes("unknown-vendor-v9")));

  // Embedded base64 data URL was extracted for StudioAssetStore import.
  assert.equal(result.embeddedImages.length, 1);
  assert.equal(result.embeddedImages[0]?.mimeType, "image/png");
  assert.equal(result.embeddedImages[0]?.field, "assetId");
  assert.equal(result.embeddedImages[0]?.base64, TINY_PNG_BASE64);

  // Converted document strictly passes Aiden schema v1 and structural graph validation.
  const fullDoc = {
    ...result.document,
    id: "imported-wf",
    revision: 1,
    createdAt: 100,
    updatedAt: 100,
  };
  const parsed = parseWorkflowDocV1(fullDoc);
  assert.equal(parsed.ok, true, parsed.ok ? "" : parsed.issues.join("; "));
  assert.deepEqual(validateWorkflowGraph(fullDoc), []);

  const gen1 = fullDoc.nodes.find((node) => node.id === "gen-1");
  assert.equal(gen1?.type, "generate-image");
  if (gen1?.type === "generate-image") {
    assert.deepEqual(gen1.data.model, { provider: "google", id: "gemini-3-pro-image-preview" });
    assert.equal(gen1.data.aspectRatio, "16:9");
    assert.equal(gen1.data.resolution, "2K");
    assert.equal(gen1.data.count, 2);
    assert.equal(gen1.data.seed, 42);
  }

  const promptNode = fullDoc.nodes.find((node) => node.id === "p-1");
  assert.equal(promptNode?.parentId, "grp-1");
  assert.equal(fullDoc.edges.length, 8);
});

test("convertExternalWorkflowJson rejects non-workflow JSON and drops cyclic edges with warnings", () => {
  assert.equal(convertExternalWorkflowJson({ hello: "world" }).ok, false);

  const cyclic = convertExternalWorkflowJson({
    name: "Cyclic",
    nodes: [
      { id: "g1", type: "nanoBanana", position: { x: 0, y: 0 }, data: {} },
      { id: "g2", type: "nanoBanana", position: { x: 200, y: 0 }, data: {} },
    ],
    edges: [
      { id: "e1", source: "g1", target: "g2", targetHandle: "references" },
      { id: "e2", source: "g2", target: "g1", targetHandle: "references" },
    ],
  });
  assert.equal(cyclic.ok, true);
  if (!cyclic.ok) return;
  assert.equal(cyclic.document.edges.length, 1);
  assert.ok(cyclic.warnings.some((warning) => warning.toLowerCase().includes("cyclic")));
});

test("convertExternalWorkflowJson sanitizes NaN count, duplicate node IDs, oversized multibyte annotations, and truncated group parents", () => {
  const hostile = convertExternalWorkflowJson({
    name: "Hostile",
    nodes: [
      { id: "dup", type: "prompt", position: { x: 0, y: 0 }, data: { text: "first" } },
      { id: "dup", type: "prompt", position: { x: 100, y: 0 }, data: { text: "second" } },
      { id: "gen", type: "nanoBanana", position: { x: 200, y: 0 }, data: { count: Number.NaN } },
      {
        id: "ann",
        type: "annotation",
        position: { x: 300, y: 0 },
        // 80,000 4-byte emoji characters = 80k UTF-16 code points / 160k UTF-16 units (< 256 KiB),
        // but 320,000 UTF-8 bytes (> 256 KiB maxStrokesJsonBytes).
        data: { annotations: [{ text: "🎨".repeat(80_000) }] },
      },
      // Fill up to maxNodes so the trailing group node is truncated while an earlier child references it.
      { id: "orphan-child", type: "prompt", parentId: "late-group", position: { x: 10, y: 10 }, data: { text: "child" } },
      ...Array.from({ length: 500 }, (_, i) => ({
        id: `pad-${i}`,
        type: "prompt",
        position: { x: i, y: 0 },
        data: { text: "x" },
      })),
      { id: "late-group", type: "group", position: { x: 0, y: 0 }, data: { label: "Truncated" } },
    ],
    edges: [],
  });
  assert.equal(hostile.ok, true);
  if (!hostile.ok) return;
  const fullDoc = {
    ...hostile.document,
    id: "hostile-wf",
    revision: 1,
    createdAt: 1,
    updatedAt: 1,
  };
  const parsed = parseWorkflowDocV1(fullDoc);
  assert.equal(parsed.ok, true, parsed.ok ? "" : parsed.issues.join("; "));
  assert.deepEqual(validateWorkflowGraph(fullDoc), []);

  const gen = fullDoc.nodes.find((n) => n.id === "gen");
  assert.ok(gen?.type === "generate-image" && gen.data.count === 1);
  const ann = fullDoc.nodes.find((n) => n.id === "ann");
  assert.ok(ann?.type === "annotation" && ann.data.strokesJson === undefined);
  const orphan = fullDoc.nodes.find((n) => n.id === "orphan-child");
  assert.ok(orphan && orphan.parentId === undefined);
});

test("convertExternalWorkflowJson imports external workflow fixtures: selectedModel, nested parameters, promptConstructor, llmGenerate outputText/model, Konva annotations, and group.locked", () => {
  const realFixture = {
    version: 1,
    id: "nb-real-01",
    name: "Product Campaign Pipeline",
    viewport: { x: 10, y: 20, zoom: 0.9 },
    groups: [
      {
        id: "grp-lock",
        title: "Frozen Base",
        color: "amber",
        locked: true,
        collapsed: false,
        position: { x: 0, y: 0 },
        size: { width: 820, height: 480 },
      },
    ],
    nodes: [
      {
        id: "var-style",
        type: "prompt",
        groupId: "grp-lock",
        position: { x: 20, y: 40 },
        data: { customTitle: "style", prompt: "editorial studio lighting" },
      },
      {
        id: "var-subject",
        type: "prompt",
        groupId: "grp-lock",
        position: { x: 20, y: 180 },
        data: { customTitle: "subject", prompt: "ceramic espresso cup" },
      },
      {
        id: "ctor-1",
        type: "promptConstructor",
        position: { x: 280, y: 80 },
        data: {
          customTitle: "Hero Prompt",
          template: "Minimalist photo of @subject with @style, contact@brand.com watermark free",
          availableVars: [
            { name: "subject", value: "ceramic espresso cup", nodeId: "var-subject" },
            { name: "style", value: "editorial studio lighting", nodeId: "var-style" },
          ],
        },
      },
      {
        id: "llm-nb",
        type: "llmGenerate",
        position: { x: 540, y: 80 },
        data: {
          provider: "google",
          model: "gemini-2.5-flash",
          systemPrompt: "Expand into art direction",
          outputText: "Warm directional rim light over matte ceramic espresso cup",
        },
      },
      {
        id: "ann-konva",
        type: "annotation",
        position: { x: 540, y: 280 },
        data: {
          mode: "annotate",
          annotations: [
            { type: "freehand", points: [10, 20, 30, 40, 50, 60], stroke: "#2563eb", strokeWidth: 8, x: 5, y: 5 },
            { type: "arrow", points: [100, 100, 220, 160], stroke: "#ef4444", strokeWidth: 4 },
            { type: "rectangle", x: 40, y: 50, width: 120, height: 80, stroke: "#16a34a", strokeWidth: 3 },
            { type: "text", x: 180, y: 60, text: "Highlight rim", fill: "#ffffff", fontSize: 32 },
          ],
        },
      },
      {
        id: "gen-fal",
        type: "nanoBanana",
        position: { x: 860, y: 80 },
        data: {
          // External workflow exports can leave legacy `model` and `aspectRatio` defaults alongside `selectedModel` and `parameters`.
          model: "nano-banana-pro",
          aspectRatio: "1:1",
          selectedModel: {
            provider: "fal",
            modelId: "fal-ai/flux-2-pro",
            displayName: "FLUX.2 Pro",
          },
          parameters: {
            aspect_ratio: "16:9",
            seed: 777,
            num_inference_steps: 28,
            guidance_scale: 4.5,
            negative_prompt: "blurry, watermark",
            output_format: "jpg",
            image_size: "2K",
            quality: "high",
            num_images: 3,
          },
        },
      },
      {
        id: "gen-rep",
        type: "generateImage",
        position: { x: 860, y: 360 },
        data: {
          selectedModel: {
            provider: "replicate",
            modelId: "bytedance/seedream-5-pro",
            displayName: "Seedream 5 Pro",
          },
          parameters: {
            guidance: 6.2,
            num_outputs: 2,
            resolution: "4K",
            output_format: "webp",
          },
        },
      },
    ],
    edges: [
      { id: "e-v1", source: "var-style", sourceHandle: "text", target: "ctor-1", targetHandle: "text" },
      { id: "e-v2", source: "var-subject", sourceHandle: "text", target: "ctor-1", targetHandle: "text" },
      { id: "e-l1", source: "ctor-1", sourceHandle: "text", target: "llm-nb", targetHandle: "prompt" },
      { id: "e-g1", source: "llm-nb", sourceHandle: "text", target: "gen-fal", targetHandle: "prompt" },
      { id: "e-a1", source: "ann-konva", sourceHandle: "image", target: "gen-fal", targetHandle: "image" },
    ],
  };

  const result = convertExternalWorkflowJson(realFixture);
  assert.equal(result.ok, true);
  if (!result.ok) return;

  const fullDoc = {
    ...result.document,
    id: "nb-imported",
    revision: 1,
    createdAt: 100,
    updatedAt: 100,
  };
  const parsed = parseWorkflowDocV1(fullDoc);
  assert.equal(parsed.ok, true, parsed.ok ? "" : parsed.issues.join("; "));
  assert.deepEqual(validateWorkflowGraph(fullDoc), []);

  // 1. Group locked flag preserved.
  const grp = fullDoc.nodes.find((n) => n.id === "grp-lock");
  assert.equal(grp?.type, "group");
  if (grp?.type === "group") assert.equal(grp.data.locked, true);

  // 2. promptConstructor mapped to prompt with `@var` -> `${var}` (leaving emails intact) + variable edges wired.
  const ctor = fullDoc.nodes.find((n) => n.id === "ctor-1");
  assert.equal(ctor?.type, "prompt");
  if (ctor?.type === "prompt") {
    assert.equal(ctor.data.text, "Minimalist photo of ${subject} with ${style}, contact@brand.com watermark free");
  }
  const ctorVarEdges = fullDoc.edges.filter((e) => e.target === "ctor-1" && e.targetPort === "variables");
  assert.deepEqual(ctorVarEdges.map((e) => e.source), ["var-style", "var-subject"]);

  // 3. llmGenerate preserved outputText + provider/model.
  const llm = fullDoc.nodes.find((n) => n.id === "llm-nb");
  assert.equal(llm?.type, "llm-prompt");
  if (llm?.type === "llm-prompt") {
    assert.equal(llm.data.lastOutput, "Warm directional rim light over matte ceramic espresso cup");
    assert.deepEqual(llm.data.model, { provider: "google", id: "gemini-2.5-flash" });
  }

  // 4. Konva annotation shapes translated cleanly into Aiden AnnotationStroke[] and parsed by annotation-canvas-core.
  const ann = fullDoc.nodes.find((n) => n.id === "ann-konva");
  assert.equal(ann?.type, "annotation");
  if (ann?.type === "annotation") {
    const strokes = parseAnnotationStrokes(ann.data.strokesJson);
    assert.deepEqual(strokes, [
      {
        kind: "brush",
        color: "#2563eb",
        width: 8,
        points: [
          { x: 15, y: 25 },
          { x: 35, y: 45 },
          { x: 55, y: 65 },
        ],
      },
      { kind: "arrow", color: "#ef4444", width: 4, start: { x: 100, y: 100 }, end: { x: 220, y: 160 } },
      { kind: "rect", color: "#16a34a", width: 3, start: { x: 40, y: 50 }, end: { x: 160, y: 130 } },
      { kind: "text", color: "#ffffff", width: 10, at: { x: 180, y: 60 }, text: "Highlight rim" },
    ]);
  }

  // 5. selectedModel + nested data.parameters merged cleanly.
  const genFal = fullDoc.nodes.find((n) => n.id === "gen-fal");
  assert.equal(genFal?.type, "generate-image");
  if (genFal?.type === "generate-image") {
    assert.deepEqual(genFal.data.model, { provider: "fal", id: "fal-ai/flux-2-pro" });
    assert.equal(genFal.data.aspectRatio, "16:9");
    assert.equal(genFal.data.seed, 777);
    assert.equal(genFal.data.steps, 28);
    assert.equal(genFal.data.guidanceScale, 4.5);
    assert.equal(genFal.data.negativePrompt, "blurry, watermark");
    assert.equal(genFal.data.outputFormat, "jpeg");
    assert.equal(genFal.data.resolution, "2K");
    assert.equal(genFal.data.quality, "high");
    assert.equal(genFal.data.count, 3);
  }

  const genRep = fullDoc.nodes.find((n) => n.id === "gen-rep");
  assert.equal(genRep?.type, "generate-image");
  if (genRep?.type === "generate-image") {
    assert.deepEqual(genRep.data.model, { provider: "replicate", id: "bytedance/seedream-5-pro" });
    assert.equal(genRep.data.guidanceScale, 6.2);
    assert.equal(genRep.data.count, 2);
    assert.equal(genRep.data.resolution, "4K");
    assert.equal(genRep.data.outputFormat, "webp");
  }
});

test("every curated template in WORKFLOW_TEMPLATES produces a schema-valid and graph-valid workflow", () => {
  assert.deepEqual(
    WORKFLOW_TEMPLATES.map((entry) => entry.id),
    [...IMAGE_WORKFLOW_TEMPLATES],
  );
  for (const entry of WORKFLOW_TEMPLATES) {
    let seq = 0;
    const doc = workflowFromTemplate({
      template: entry.id,
      workflowId: `tpl-${entry.id}`,
      now: 1_000,
      nextId: () => `n-${++seq}`,
      model: { provider: "openrouter", id: "google/gemini-3.1-flash-image" },
    });
    assert.equal(doc.nodes.length, entry.nodeCount, `nodeCount mismatch for ${entry.id}`);
    const parsed = parseWorkflowDocV1(doc);
    assert.equal(parsed.ok, true, `${entry.id}: ${parsed.ok ? "" : parsed.issues.join("; ")}`);
    assert.deepEqual(validateWorkflowGraph(doc), [], `graph issues for ${entry.id}`);
  }
});
