import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { writeWorkspaceBinaryFile } from "./coding-tools.js";
import { createPiModelImageReferences } from "./pi-model-image-references.js";
import type { Attachment } from "./types.js";
import test from "node:test";
import type { AssistantImages, ClassifierResult, ImageContent, Usage } from "@earendil-works/pi-ai";
import {
  checkImageSavePath,
  createPiModelTools,
  describeImageSave,
  classifierApprovalFor,
  imageSavePaths,
  piModelOperationProviderLabel,
  piModelOperationsSystemPrompt,
  piModelOperationUsage,
  resolvePiModelImageInputs,
  type PiModelSavedImage,
  type PiModelToolsHost,
} from "./pi-model-tools.js";

const PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const image: ImageContent = { type: "image", mimeType: "image/png", data: PNG };
const usage: Usage = {
  input: 10,
  output: 5,
  cacheRead: 0,
  cacheWrite: 0,
  totalTokens: 15,
  cost: { input: 0.1, output: 0.2, cacheRead: 0, cacheWrite: 0, total: 0.3 },
};
const questionSet = {
  category: {
    type: "choice",
    instructions: "Choose the topic",
    criteria: { code: "Software", other: "Other topics" },
  },
  urgency: {
    type: "score",
    instructions: "Rate urgency",
    criteria: ["Low", "High"],
  },
  relevant: {
    type: "bool",
    instructions: "Is it relevant?",
    criteria: { true: "Relevant", false: "Irrelevant" },
  },
};
type FakeModels = PiModelToolsHost["imageModels"] & PiModelToolsHost["classifierModels"];
/** The fixture fake serves both registries; separation has its own test below. */
const registries = (models: FakeModels) => ({ imageModels: models, classifierModels: models });
function fixture() {
  const catalog = [
    {
      type: "image",
      input: ["text", "image"],
      provider: "fixture",
      id: "image",
      name: "Image",
      api: "fixture-images",
      baseUrl: "https://secret.invalid",
      headers: { Authorization: "must-never-leak" },
    },
    {
      type: "classifier",
      provider: "fixture",
      id: "classifier",
      name: "Classifier",
      api: "fixture-classifier",
      baseUrl: "https://secret.invalid",
    },
  ];
  const controls = {
    catalog,
    spoof: false,
    imageCalls: 0,
    classifyCalls: 0,
    listed: 0,
    imageSignal: undefined as AbortSignal | undefined,
    imageMetadata: undefined as Record<string, unknown> | undefined,
    imageContext: undefined as unknown,
    classifierContext: undefined as unknown,
    classifierSignal: undefined as AbortSignal | undefined,
    imageEffect: undefined as (() => void) | undefined,
    imageResult: {
      api: "fixture-images",
      provider: "fixture",
      model: "image",
      output: [image],
      usage,
      stopReason: "stop",
      timestamp: 1,
    } as AssistantImages,
    classifierResult: {
      api: "fixture-classifier",
      provider: "fixture",
      model: "classifier",
      answers: {
        category: {
          type: "choice",
          choice: "code",
          probabilities: { code: 0.9, other: 0.1 },
          confidence: 0.9,
        },
        urgency: { type: "score", score: 0.7, confidence: 0.8 },
        relevant: { type: "bool", probability: 0.95 },
      },
      usage,
      stopReason: "stop",
      timestamp: 1,
    } as ClassifierResult,
  };
  const models = {
    getAvailableOfType: async (type: string) => {
      controls.listed++;
      return catalog.filter((entry) => entry.type === type);
    },
    getModelOfType: (type: string, provider: string, id: string) =>
      controls.spoof
        ? catalog[1]
        : catalog.find(
            (entry) => entry.type === type && entry.provider === provider && entry.id === id,
          ),
    generateImages: async (
      _model: unknown,
      _context: unknown,
      options: { signal?: AbortSignal; metadata?: Record<string, unknown> },
    ) => {
      controls.imageCalls++;
      controls.imageSignal = options.signal;
      controls.imageMetadata = options.metadata;
      controls.imageContext = _context;
      controls.imageEffect?.();
      return controls.imageResult;
    },
    classify: async (_model: unknown, _context: unknown, options: { signal?: AbortSignal }) => {
      controls.classifyCalls++;
      controls.classifierContext = _context;
      controls.classifierSignal = options.signal;
      return controls.classifierResult;
    },
  } as unknown as FakeModels;
  const staged: ImageContent[] = [];
  const tools = createPiModelTools({
    ...registries(models),
    onImage: async (_id, item) => {
      staged.push(item);
    },
  });
  const get = (name: string) => tools.find((tool) => tool.name === name)!;
  return { controls, models, tools, get, staged };
}
const imageRequest = {
  provider: "fixture",
  model: "image",
  prompt: "Draw a small lighthouse",
};
const classifierRequest = {
  provider: "fixture",
  model: "classifier",
  state: { subject: "Please review this code", count: 2 },
  questions: questionSet,
};

test("operation inventory includes only projected image/classifier metadata, never credentials or endpoints", async () => {
  const { get, controls } = fixture();
  const result = await get("list_operation_models").execute("list", {});
  assert.deepEqual(result.structuredContent, {
    models: [
      {
        provider: "fixture",
        model: "image",
        label: "Image",
        type: "image",
        acceptsReferenceImages: true,
      },
      {
        provider: "fixture",
        model: "classifier",
        label: "Classifier",
        type: "classifier",
      },
    ],
    truncated: false,
  });
  assert.doesNotMatch(JSON.stringify(result), /secret.invalid|Authorization|must-never-leak/);
  assert.equal(controls.imageCalls + controls.classifyCalls, 0);
  const single = await get("list_operation_models").execute("list", {
    type: "classifier",
  });
  assert.equal((single.structuredContent as { models: unknown[] }).models.length, 1);
  controls.catalog.push(
    ...Array.from({ length: 105 }, (_, i) => ({
      ...controls.catalog[0]!,
      id: `image-${i}`,
    })),
  );
  const bounded = await get("list_operation_models").execute("list", {
    type: "image",
  });
  assert.equal((bounded.structuredContent as { models: unknown[] }).models.length, 100);
  assert.equal((bounded.structuredContent as { truncated: boolean }).truncated, true);
});

test("image generation validates an entire batch before staging and carries usage", async () => {
  const { get, staged, controls } = fixture();
  const signal = new AbortController().signal;
  const result = await get("generate_image").execute("generate", imageRequest, signal);
  assert.equal(result.isError, undefined);
  assert.equal(result.content.filter((part) => part.type === "image").length, 1);
  assert.deepEqual(staged, [image]);
  assert.deepEqual(result.usage, usage);
  assert.equal(controls.imageSignal, signal);
  staged.length = 0;
  controls.imageResult.output = [image, { ...image, data: "!!!!" }];
  const invalid = await get("generate_image").execute("invalid", imageRequest);
  assert.equal(invalid.isError, true);
  assert.deepEqual(invalid.usage, usage);
  assert.deepEqual(staged, [], "a later malformed image must not leave earlier images staged");
});

test("a requested aspect ratio is validated and forwarded as request metadata", async () => {
  const { get, controls } = fixture();
  await get("generate_image").execute("wide", { ...imageRequest, aspectRatio: "16:9" });
  assert.deepEqual(controls.imageMetadata, { aspectRatio: "16:9" });
  await get("generate_image").execute("default", imageRequest);
  assert.equal(
    controls.imageMetadata,
    undefined,
    "no ratio means no metadata, so the model keeps its default",
  );
  const calls = controls.imageCalls;
  for (const aspectRatio of ["21:9", "16x9", 1.5])
    await assert.rejects(
      get("generate_image").execute("bad", { ...imageRequest, aspectRatio }),
      /Aspect ratio must be one of/,
    );
  assert.equal(controls.imageCalls, calls, "an unknown ratio never reaches a provider");
});

test("model type and request validation reject endpoints, credentials, oversized input and wrong inventories before requests", async () => {
  const { get, controls } = fixture();
  for (const args of [
    { ...imageRequest, endpoint: "https://attacker.invalid" },
    { ...imageRequest, apiKey: "secret" },
    { ...imageRequest, prompt: "x".repeat(16_385) },
    { ...imageRequest, model: "classifier" },
  ]) {
    await assert.rejects(get("generate_image").execute("invalid", args));
  }
  controls.spoof = true;
  await assert.rejects(
    get("generate_image").execute("wrong-kind", imageRequest),
    /Unknown image model/,
  );
  assert.equal(controls.imageCalls, 0);
});

test("image errors, cancellation, output limits and artifact failures retain billed usage without success artifacts", async () => {
  const { get, controls, staged, models } = fixture();
  for (const stopReason of ["error", "aborted"] as const) {
    controls.imageResult.stopReason = stopReason;
    const result = await get("generate_image").execute("failed", imageRequest);
    assert.equal(result.isError, true);
    assert.deepEqual(result.usage, usage);
    assert.equal(staged.length, 0);
  }
  controls.imageResult.stopReason = "stop";
  for (const output of [
    Array.from({ length: 5 }, () => image),
    [{ ...image, data: Buffer.alloc(8 * 1024 * 1024 + 1).toString("base64") }],
    [{ ...image, mimeType: "image/jpeg" }],
    [],
  ]) {
    controls.imageResult.output = output;
    const result = await get("generate_image").execute("oversized", imageRequest);
    assert.equal(result.isError, true);
    assert.deepEqual(result.usage, usage);
    assert.equal(staged.length, 0);
  }
  controls.imageResult.output = [image];
  const controller = new AbortController();
  controls.imageEffect = () => controller.abort();
  const cancelled = await get("generate_image").execute(
    "cancelled",
    imageRequest,
    controller.signal,
  );
  assert.equal(cancelled.isError, true);
  assert.deepEqual(cancelled.usage, usage);
  assert.equal(staged.length, 0);
  controls.imageEffect = undefined;
  const failingArtifact = createPiModelTools({
    ...registries(models),
    onImage: async () => {
      throw new Error("Disk full");
    },
  }).find((tool) => tool.name === "generate_image")!;
  const result = await failingArtifact.execute("disk", imageRequest);
  assert.equal(result.isError, true);
  assert.deepEqual(result.usage, usage);
});

test("classification supports choice, score and bool answers with bounded structured state and usage", async () => {
  const { get, controls } = fixture();
  const signal = new AbortController().signal;
  const result = await get("classify").execute("classification", classifierRequest, signal);
  assert.deepEqual(result.structuredContent, {
    answers: controls.classifierResult.answers,
  });
  assert.deepEqual(result.usage, usage);
  assert.equal(controls.classifierSignal, signal);
  assert.equal(controls.classifyCalls, 1);
});

test("malformed classifier questions/state cannot trigger requests or evaluate accessors", async () => {
  const { get, controls } = fixture();
  const cycle: Record<string, unknown> = {};
  cycle.self = cycle;
  let accessed = false;
  for (const state of [
    [],
    cycle,
    { text: "x".repeat(32_769) },
    {
      get secret() {
        accessed = true;
        return "private";
      },
    },
  ]) {
    await assert.rejects(get("classify").execute("invalid", { ...classifierRequest, state }));
  }
  for (const questions of [
    {},
    { q: { type: "boolean", instructions: "x", criteria: {} } },
    { q: { type: "bool", instructions: "x", criteria: { true: "yes" } } },
    { q: { type: "score", instructions: "x", criteria: ["one"] } },
    {
      q: {
        type: "choice",
        instructions: "x",
        criteria: { only: "One" },
        endpoint: "extra",
      },
    },
  ]) {
    await assert.rejects(get("classify").execute("invalid", { ...classifierRequest, questions }));
  }
  assert.equal(accessed, false);
  assert.equal(controls.classifyCalls, 0);
});

test("classifier provider failures and invalid answer identities preserve usage and never present partial answers", async () => {
  const { get, controls } = fixture();
  controls.classifierResult.stopReason = "error";
  const failure = await get("classify").execute("error", classifierRequest);
  assert.equal(failure.isError, true);
  assert.deepEqual(failure.usage, usage);
  controls.classifierResult.stopReason = "stop";
  controls.classifierResult.answers.category = {
    type: "choice",
    choice: "unrequested",
    probabilities: { unrequested: 1 },
    confidence: 1,
  };
  const invalid = await get("classify").execute("invalid", classifierRequest);
  assert.equal(invalid.isError, true);
  assert.equal(invalid.structuredContent, undefined);
  assert.deepEqual(invalid.usage, usage);
  await assert.rejects(
    get("classify").execute("aborted", classifierRequest, AbortSignal.abort()),
    /abort/i,
  );
  assert.equal(controls.classifyCalls, 2);
});

test("provider accounting is once per paid call and survives failed rendering and provider results", async () => {
  const { models, controls } = fixture();
  const records: Parameters<NonNullable<PiModelToolsHost["onUsage"]>>[0][] = [];
  const tools = createPiModelTools({
    ...registries(models),
    onImage: async () => {
      throw new Error("staging unavailable");
    },
    onUsage: async (record) => {
      records.push(record);
    },
  });
  const generated = await tools[1]!.execute("render-failure", imageRequest);
  assert.equal(generated.isError, true);
  assert.deepEqual(generated.usage, usage);
  assert.equal(records.length, 1);
  assert.equal(records[0]!.model, "image");
  assert.equal(records[0]!.status, "completed"); // Paid inference succeeded even though presentation failed.
  controls.classifierResult.stopReason = "error";
  await tools[2]!.execute("provider-failure", classifierRequest);
  assert.equal(records.length, 2);
  assert.equal(records[1]!.status, "failed");
  assert.deepEqual(records[1]!.usage, usage);
  await tools[0]!.execute("inventory", {});
  assert.equal(records.length, 2);
  models.classify = async () => {
    throw new Error("network failed");
  };
  await assert.rejects(tools[2]!.execute("network", classifierRequest), /network failed/);
  assert.equal(records.length, 3);
  assert.equal(records[2]!.status, "failed");
  assert.equal(records[2]!.usage, undefined);
});

test("real codemode nested paid calls retain host disclosure admission and bill once", async () => {
  const { createFauxCore, fauxAssistantMessage, fauxToolCall } =
    await import("@earendil-works/pi-ai/providers/faux");
  const { PiAgentRuntimeHarness } = await import("./pi-agent-runtime-harness.js");
  const { createPiCodemodeTool } = await import("./pi-codemode.js");
  const { DISCLOSURE_APPROVAL_TOOL_NAMES } = await import("./coding-tools.js");
  const { convertToLlm } = await import("./pi-legacy-harness.js");
  for (const allow of [false, true]) {
    const { models, controls } = fixture();
    let charged = 0,
      prompts = 0;
    const modelTools = createPiModelTools({
      ...registries(models),
      onImage: async () => {},
      onUsage: async () => {
        charged++;
      },
    });
    const core = createFauxCore({ provider: `model-operations-${allow}` });
    core.setResponses([
      fauxAssistantMessage(
        [
          fauxToolCall("codemode", {
            code: `const r = await tools.generate_image(${JSON.stringify(imageRequest)}); text(r.isError);`,
          }),
        ],
        { stopReason: "toolUse" },
      ),
      fauxAssistantMessage("done"),
    ]);
    const codemode = createPiCodemodeTool({
      tools: () => harness.getCallableTools(),
      executeTool: (...args) => harness.executeNestedToolCall(...args),
    });
    const harness: InstanceType<typeof PiAgentRuntimeHarness> = new PiAgentRuntimeHarness({
      convertToLlm,
      streamFn: core.streamSimple,
      initialState: {
        model: core.getModel(),
        systemPrompt: "Test",
        thinkingLevel: "off",
        messages: [],
        tools: [...modelTools, codemode],
      },
      beforeToolCall: async ({ toolCall }) => {
        if (!DISCLOSURE_APPROVAL_TOOL_NAMES.has(toolCall.name)) return;
        prompts++;
        return allow ? undefined : { block: true, reason: "User declined disclosure" };
      },
    });
    let countedTokens = 0;
    harness.subscribe((event) => {
      if (event.type === "tool_execution_end")
        countedTokens += piModelOperationUsage(event.toolName, event.result)?.totalTokens ?? 0;
    });
    try {
      await harness.prompt("run");
      assert.equal(countedTokens, allow ? 15 : 0);
      assert.equal(prompts, 1);
      assert.equal(controls.imageCalls, allow ? 1 : 0);
      assert.equal(charged, allow ? 1 : 0);
      const parent = harness.state.messages.find(
        (message) => message.role === "toolResult" && message.toolName === "codemode",
      );
      assert.ok(parent?.role === "toolResult");
      assert.equal((parent.content[0] as { text: string }).text, allow ? "false" : "true");
    } finally {
      await harness.dispose();
    }
  }
});

test("accounting failures cannot erase paid result usage or mask provider errors", async () => {
  const { models } = fixture();
  let presented = 0;
  const tools = createPiModelTools({
    ...registries(models),
    onImage: async () => {
      presented++;
    },
    onUsage: async () => {
      throw new Error("local ledger unavailable");
    },
  });
  const generated = await tools[1]!.execute("paid", imageRequest);
  assert.equal(generated.isError, undefined);
  assert.deepEqual(generated.usage, usage);
  assert.equal(presented, 1);
  models.classify = async () => {
    throw new Error("original provider failure");
  };
  await assert.rejects(tools[2]!.execute("failed", classifierRequest), /original provider failure/);
});

function referenceAttachment(id = "chat-image"): Attachment {
  return {
    id,
    name: "Original.png",
    kind: "image",
    mimeType: "image/png",
    size: Buffer.from(PNG, "base64").length,
    data: PNG,
  };
}

test("image references list metadata only and edit with current-chat images after explicit disclosure", async () => {
  const attachment = referenceAttachment();
  const generated = referenceAttachment("generated-image");
  let current = [attachment];
  let chatReads = 0;
  const references = createPiModelImageReferences({
    snapshot: current,
    readCurrent: async () => {
      chatReads++;
      return current;
    },
    generated: () => [generated],
  });
  const { models, controls } = fixture();
  let accounted = 0;
  const tools = createPiModelTools({
    ...registries(models),
    ...references,
    onUsage: async () => {
      accounted++;
    },
    onImage: async () => {},
  });
  const listed = await tools
    .find((tool) => tool.name === "list_image_references")!
    .execute("list", {});
  assert.deepEqual(
    (listed.structuredContent as { images: { id: string }[] }).images.map((item) => item.id),
    ["chat-image", "generated-image"],
  );
  assert.doesNotMatch(JSON.stringify(listed), /iVBOR/);
  const args = {
    ...imageRequest,
    referenceImageIds: ["chat-image", "generated-image"],
  };
  chatReads = 0;
  const summary = await references.disclosure(args);
  assert.match(summary, /2 reference images \(140 bytes total\)/);
  assert.match(summary, /Original.png \[chat-image\]/);
  assert.equal(chatReads, 1, "disclosure reads the chat once for the whole batch");
  const result = await tools[1]!.execute("edit", args);
  assert.equal(result.isError, undefined);
  assert.equal(chatReads, 2, "execution re-checks authority with one more read");
  assert.deepEqual(controls.imageContext, {
    input: [{ type: "text", text: imageRequest.prompt }, image, image],
  });
  assert.equal(accounted, 1);
  current = [];
  await assert.rejects(tools[1]!.execute("removed-after-approval", args), /missing, changed/);
  assert.equal(controls.imageCalls, 1);
  assert.equal(accounted, 1);
});

test("blank sanitized image names remain usable through listing, disclosure and image editing", async () => {
  for (const name of ["   ", "\u0000\t\n\u007f", " ".repeat(64) + "outside-truncation.png"]) {
    const attachment = { ...referenceAttachment(), name };
    const references = createPiModelImageReferences({
      snapshot: [attachment],
      readCurrent: async () => [attachment],
      generated: () => [],
    });
    const { models, controls } = fixture();
    const tools = createPiModelTools({
      ...registries(models),
      ...references,
      onImage: async () => {},
    });
    const listed = await tools
      .find((tool) => tool.name === "list_image_references")!
      .execute("list", {});
    assert.equal(
      (listed.structuredContent as { images: { name: string }[] }).images[0]?.name,
      "Image",
    );
    const args = { ...imageRequest, referenceImageIds: [attachment.id] };
    assert.match(await references.disclosure(args), /Image \[chat-image\] — 70 bytes/u);
    const result = await tools
      .find((tool) => tool.name === "generate_image")!
      .execute("edit", args);
    assert.equal(result.isError, undefined);
    assert.equal(controls.imageCalls, 1);
    assert.deepEqual(controls.imageContext, {
      input: [{ type: "text", text: imageRequest.prompt }, image],
    });
  }
});

test("reference authority rejects foreign, changed, ambiguous or malformed images before paid dispatch", async () => {
  const original = referenceAttachment();
  let current = [original];
  const references = createPiModelImageReferences({
    snapshot: current,
    readCurrent: async () => current,
    generated: () => [],
  });
  const { models, controls } = fixture();
  const tool = createPiModelTools({
    ...registries(models),
    ...references,
    onImage: async () => {},
  })[1]!;
  for (const referenceImageIds of [
    ["other-chat"],
    ["file:///secret.png"],
    ["chat-image", "chat-image"],
    Array.from({ length: 5 }, (_, i) => `image-${i}`),
  ]) {
    await assert.rejects(tool.execute("invalid", { ...imageRequest, referenceImageIds }));
  }
  current = [{ ...original, data: "AAAA" }];
  await assert.rejects(references.resolveImage(original.id), /missing, changed/);
  current = [original, { ...original, data: "AAAA" }];
  assert.deepEqual(await references.listImages(), []);
  const malformed = createPiModelTools({
    ...registries(models),
    resolveImage: async () => ({
      name: "broken.png",
      image: { ...image, data: "!!!!" },
    }),
    onImage: async () => {},
  })[1]!;
  await assert.rejects(
    malformed.execute("malformed", {
      ...imageRequest,
      referenceImageIds: ["known"],
    }),
    /Invalid generated image/,
  );
  assert.equal(controls.imageCalls, 0);
});

test("reference decoding, aggregate pixels, cancellation and model input capability are checked before requests", async () => {
  const { models, controls } = fixture();
  const bytes = Buffer.from(PNG, "base64");
  bytes.writeUInt32BE(4000, 16);
  bytes.writeUInt32BE(5000, 20);
  const large = { ...image, data: bytes.toString("base64") };
  await assert.rejects(
    resolvePiModelImageInputs({ resolveImage: async () => ({ name: "large.png", image: large }) }, [
      "a",
      "b",
      "c",
    ]),
    /decoded-pixel limit/,
  );
  const tooBig = {
    ...image,
    data: Buffer.alloc(8 * 1024 * 1024 + 1).toString("base64"),
  };
  await assert.rejects(
    resolvePiModelImageInputs({ resolveImage: async () => ({ name: "huge.png", image: tooBig }) }, [
      "large",
    ]),
    /image/,
  );
  const controller = new AbortController();
  const aborting = createPiModelTools({
    ...registries(models),
    resolveImage: async () => {
      controller.abort();
      return { name: "input.png", image };
    },
    onImage: async () => {},
  })[1]!;
  await assert.rejects(
    aborting.execute("abort", { ...imageRequest, referenceImageIds: ["one"] }, controller.signal),
    /abort/i,
  );
  (controls.catalog[0] as { input?: string[] }).input = ["text"];
  const textOnly = createPiModelTools({
    ...registries(models),
    resolveImage: async () => ({ name: "input.png", image }),
    onImage: async () => {},
  })[1]!;
  await assert.rejects(
    textOnly.execute("text-only", {
      ...imageRequest,
      referenceImageIds: ["one"],
    }),
    /does not support reference images/,
  );
  assert.equal(controls.imageCalls, 0);
});

test("classification approval includes the exact complete dispatched state and questions", async () => {
  const { get, controls } = fixture();
  const request = {
    ...classifierRequest,
    state: {
      first: "x".repeat(25_000),
      last: "PRIVATE-LATE-FIELD\u202e",
      html: "<script>private()</script>",
    },
  };
  const details = classifierApprovalFor(request, "Research provider");
  assert.equal(details.providerLabel, "Research provider");
  assert.ok(details.stateJson.includes("PRIVATE-LATE-FIELD"));
  assert.ok(!details.stateJson.includes("\u202e"));
  await get("classify").execute("complete", request);
  assert.deepEqual(JSON.parse(JSON.stringify(controls.classifierContext)), {
    state: JSON.parse(details.stateJson),
    questions: JSON.parse(details.questionsJson),
  });
  assert.equal(details.stateBytes, Buffer.byteLength(JSON.stringify(request.state)));
  assert.throws(
    () => classifierApprovalFor({ ...request, state: { data: "x".repeat(32_768) } }),
    /large|bytes|size|exceed/iu,
  );
});

test("cross-provider operation accounting uses configured or built-in display names", async () => {
  const { models } = fixture();
  const labels: string[] = [];
  const tools = createPiModelTools({
    ...registries(models),
    onImage: async () => {},
    providerLabel: (id) =>
      piModelOperationProviderLabel(
        id,
        [{ id: "fixture", label: "Research team" }],
        "Built-in name",
      ),
    onUsage: async (record) => {
      labels.push(record.providerLabel);
    },
  });
  await tools.find((tool) => tool.name === "classify")!.execute("paid", classifierRequest);
  assert.deepEqual(labels, ["Research team"]);
  assert.equal(
    piModelOperationProviderLabel("builtin", [], "Readable provider"),
    "Readable provider",
  );
});

test("denying or cancelling full classifier approval dispatches no provider request", async () => {
  const { createFauxCore, fauxAssistantMessage, fauxToolCall } =
    await import("@earendil-works/pi-ai/providers/faux");
  const { PiAgentRuntimeHarness } = await import("./pi-agent-runtime-harness.js");
  const { ToolApprovalCoordinator } = await import("./tool-approval.js");
  const { convertToLlm } = await import("./pi-legacy-harness.js");
  for (const outcome of ["deny", "cancel"] as const) {
    const { tools, controls } = fixture();
    const core = createFauxCore({ provider: `classifier-${outcome}` });
    core.setResponses([
      fauxAssistantMessage([fauxToolCall("classify", classifierRequest)], {
        stopReason: "toolUse",
      }),
      fauxAssistantMessage("done"),
    ]);
    let displayed = 0;
    const coordinator = new ToolApprovalCoordinator((prompt) => {
      assert.equal(prompt.details?.kind, "model-classification");
      if (prompt.details?.kind === "model-classification")
        assert.deepEqual(JSON.parse(prompt.details.stateJson), classifierRequest.state);
      displayed++;
      queueMicrotask(() =>
        outcome === "deny"
          ? coordinator.decide(prompt.approvalId, false)
          : coordinator.cancelStream("classification"),
      );
    });
    const harness = new PiAgentRuntimeHarness({
      convertToLlm,
      streamFn: core.streamSimple,
      initialState: {
        model: core.getModel(),
        systemPrompt: "Test",
        thinkingLevel: "off",
        messages: [],
        tools,
      },
      beforeToolCall: async ({ toolCall, args }) => {
        const approval = await coordinator.request({
          streamId: "classification",
          toolCallId: toolCall.id,
          toolName: toolCall.name,
          summary: "Classification",
          details: classifierApprovalFor(args),
        });
        return approval === "allowed"
          ? undefined
          : { block: true, reason: "User did not approve classification" };
      },
    });
    try {
      await harness.prompt("classify");
      assert.equal(displayed, 1);
      assert.equal(controls.classifyCalls, 0);
    } finally {
      await harness.dispose();
    }
  }
});

test("long image prompts are disclosed before approval and dispatched only after Allow", async () => {
  const { createFauxCore, fauxAssistantMessage, fauxToolCall } =
    await import("@earendil-works/pi-ai/providers/faux");
  const { PiAgentRuntimeHarness } = await import("./pi-agent-runtime-harness.js");
  const { ToolApprovalCoordinator } = await import("./tool-approval.js");
  const { summarizeToolCall } = await import("./coding-tools.js");
  const { convertToLlm } = await import("./pi-legacy-harness.js");
  const prompt = "x".repeat(3000) + "PRIVATE-LATE-PROMPT\nEnd of exact prompt";
  for (const outcome of ["allow", "deny", "cancel"] as const) {
    const { tools, controls } = fixture();
    const core = createFauxCore({ provider: `image-${outcome}` });
    core.setResponses([
      fauxAssistantMessage([fauxToolCall("generate_image", { ...imageRequest, prompt })], {
        stopReason: "toolUse",
      }),
      fauxAssistantMessage("done"),
    ]);
    let displayed = 0;
    const coordinator = new ToolApprovalCoordinator((approval) => {
      assert.equal(controls.imageCalls, 0, "approval must precede any provider dispatch");
      assert.ok(
        approval.summary.endsWith(JSON.stringify(prompt)),
        "the complete exact prompt must be inspectable",
      );
      assert.match(approval.summary, /fixture\/image.*charges/);
      displayed++;
      queueMicrotask(() =>
        outcome === "cancel"
          ? coordinator.cancelStream("image")
          : coordinator.decide(approval.approvalId, outcome === "allow"),
      );
    });
    const harness = new PiAgentRuntimeHarness({
      convertToLlm,
      streamFn: core.streamSimple,
      initialState: {
        model: core.getModel(),
        systemPrompt: "Test",
        thinkingLevel: "off",
        messages: [],
        tools,
      },
      beforeToolCall: async ({ toolCall, args }) => {
        const approval = await coordinator.request({
          streamId: "image",
          toolCallId: toolCall.id,
          toolName: toolCall.name,
          summary: summarizeToolCall(toolCall.name, args),
        });
        return approval === "allowed"
          ? undefined
          : { block: true, reason: "User did not approve image generation" };
      },
    });
    try {
      await harness.prompt("generate image");
      assert.equal(displayed, 1);
      assert.equal(controls.imageCalls, outcome === "allow" ? 1 : 0);
      if (outcome === "allow")
        assert.deepEqual(controls.imageContext, { input: [{ type: "text", text: prompt }] });
    } finally {
      await harness.dispose();
    }
  }
});

function registry(
  catalog: { type: string; provider: string; id: string; name: string; input?: string[] }[],
  options: { keyless?: readonly string[] } = {},
) {
  const calls = { generate: 0, classify: 0, lookups: [] as string[] };
  const models = {
    getAvailableOfType: async (type: string) =>
      catalog.filter((entry) => entry.type === type && !options.keyless?.includes(entry.provider)),
    getModelOfType: (type: string, provider: string, id: string) => {
      calls.lookups.push(`${type}:${provider}/${id}`);
      return catalog.find(
        (entry) => entry.type === type && entry.provider === provider && entry.id === id,
      );
    },
    generateImages: async (model: { api?: string; provider: string; id: string }) => {
      calls.generate++;
      return {
        api: "fixture-images",
        provider: model.provider,
        model: model.id,
        output: [image],
        stopReason: "stop",
        timestamp: 1,
      };
    },
    classify: async () => {
      calls.classify++;
      return { stopReason: "error", errorMessage: "unused", timestamp: 1 };
    },
  } as unknown as FakeModels;
  return { models, calls };
}

test("image operations use only the image registry and classification only the classifier registry", async () => {
  const sharedImage = {
    type: "image",
    provider: "openrouter",
    id: "chat-only-image",
    name: "Chat registry image",
    input: ["text"],
  };
  const images = registry([
    {
      type: "image",
      provider: "fal",
      id: "fal-ai/flux/schnell",
      name: "FLUX schnell",
      input: ["text"],
    },
  ]);
  const classifiers = registry([
    sharedImage,
    { type: "classifier", provider: "custom:llama", id: "qwen", name: "Qwen classifier" },
  ]);
  const operations: (string | undefined)[] = [];
  const tools = createPiModelTools({
    imageModels: images.models,
    classifierModels: classifiers.models,
    onImage: async () => {},
    onUsage: async (record) => {
      operations.push(`${record.operation}:${record.provider}`);
    },
  });
  const get = (name: string) => tools.find((tool) => tool.name === name)!;

  const listed = await get("list_operation_models").execute("list", {});
  assert.deepEqual(
    (
      listed.structuredContent as { models: { provider: string; model: string; type: string }[] }
    ).models.map((model) => `${model.type}:${model.provider}/${model.model}`),
    ["image:fal/fal-ai/flux/schnell", "classifier:custom:llama/qwen"],
    "a chat-registry image model is never offered",
  );

  await assert.rejects(
    get("generate_image").execute("chat-image", {
      provider: "openrouter",
      model: "chat-only-image",
      prompt: "A fox",
    }),
    /Unknown image model.*Settings → Web & Media → Image Generation/,
  );
  assert.equal(classifiers.calls.generate, 0);
  const generated = await get("generate_image").execute("fal", {
    provider: "fal",
    model: "fal-ai/flux/schnell",
    prompt: "A fox",
  });
  assert.equal(generated.isError, undefined);
  assert.equal(images.calls.generate, 1);

  await get("classify").execute("classify", {
    ...classifierRequest,
    provider: "custom:llama",
    model: "qwen",
  });
  assert.equal(classifiers.calls.classify, 1);
  assert.equal(images.calls.classify, 0);
  assert.ok(!images.calls.lookups.some((lookup) => lookup.startsWith("classifier:")));
  assert.deepEqual(
    operations,
    ["image:fal", "classifier:custom:llama"],
    "accounting knows which registry billed",
  );
});

test("the operations prompt names the default image model, or says where image keys are added", () => {
  const withDefault = piModelOperationsSystemPrompt({
    defaultImageModel: { provider: "fal", id: "fal-ai/flux/schnell", name: "FLUX schnell" },
  });
  assert.match(withDefault, /Default image model: fal\/fal-ai\/flux\/schnell \(FLUX schnell\)/);
  assert.match(withDefault, /Settings → Web & Media → Image Generation/);
  assert.match(withDefault, /classify/);
  const without = piModelOperationsSystemPrompt();
  assert.doesNotMatch(without, /Default image model/);
  assert.match(without, /Add an image key in Settings → Web & Media → Image Generation\./);
  const imageOnly = piModelOperationsSystemPrompt({ classifiers: false });
  assert.doesNotMatch(imageOnly, /classif/i, "a chat without classify is not told about it");
});

test("without classifier models, only the image tools exist and listing is image-scoped", async () => {
  const images = registry([
    {
      type: "image",
      provider: "fal",
      id: "fal-ai/flux/schnell",
      name: "FLUX schnell",
      input: ["text"],
    },
  ]);
  const tools = createPiModelTools({
    imageModels: images.models,
    onImage: async () => {},
    listImages: async () => [],
  });
  assert.deepEqual(tools.map((tool) => tool.name).sort(), [
    "generate_image",
    "list_image_references",
    "list_operation_models",
  ]);
  const list = tools.find((tool) => tool.name === "list_operation_models")!;
  const listed = await list.execute("list", {});
  assert.deepEqual(listed.structuredContent, {
    models: [
      {
        provider: "fal",
        model: "fal-ai/flux/schnell",
        label: "FLUX schnell",
        type: "image",
        acceptsReferenceImages: false,
      },
    ],
    truncated: false,
  });
  await assert.rejects(list.execute("list", { type: "classifier" }), /not available/);
  assert.ok(!images.calls.lookups.some((lookup) => lookup.startsWith("classifier:")));
});

test("an image model without a key, or no image model at all, points to Settings → Image Generation", async () => {
  const keyless = registry(
    [
      {
        type: "image",
        provider: "replicate",
        id: "black-forest-labs/flux-schnell",
        name: "FLUX",
        input: ["text"],
      },
    ],
    {
      keyless: ["replicate"],
    },
  );
  const empty = registry([]);
  const tools = createPiModelTools({
    imageModels: keyless.models,
    classifierModels: empty.models,
    onImage: async () => {},
  });
  const get = (name: string) => tools.find((tool) => tool.name === name)!;

  await assert.rejects(
    get("generate_image").execute("no-key", {
      provider: "replicate",
      model: "black-forest-labs/flux-schnell",
      prompt: "A fox",
    }),
    /no image key\. Add an image key in Settings → Web & Media → Image Generation\./,
  );
  assert.equal(keyless.calls.generate, 0);

  const listed = await get("list_operation_models").execute("list", { type: "image" });
  assert.deepEqual(listed.structuredContent, {
    models: [],
    truncated: false,
    imageSetup:
      "No image model is available. Add an image key in Settings → Web & Media → Image Generation.",
  });
  const classifiersOnly = await get("list_operation_models").execute("list", {
    type: "classifier",
  });
  assert.deepEqual(classifiersOnly.structuredContent, { models: [], truncated: false });
});

function savingTools(
  options: {
    save?: (path: string) => Promise<string>;
    placed?: { frameIds: string[] } | null;
  } = {},
) {
  const { controls, models } = fixture();
  const saves: { path: string; data: string }[] = [];
  const placements: PiModelSavedImage[][] = [];
  const tools = createPiModelTools({
    ...registries(models),
    onImage: async () => {},
    saveImage: async (path, item) => {
      saves.push({ path, data: item.data });
      return options.save ? options.save(path) : path;
    },
    placeImages: async (images) => {
      placements.push([...images]);
      return options.placed === undefined
        ? { frameIds: images.map((_, index) => `frame-${index + 1}`) }
        : options.placed;
    },
  });
  const generate = tools.find((tool) => tool.name === "generate_image")!;
  return { controls, saves, placements, generate };
}

const resultText = (result: { content: readonly { type: string; text?: string }[] }) =>
  result.content
    .flatMap((part) => (part.type === "text" && part.text ? [part.text] : []))
    .join("\n");

test("a generated image saved in the workspace and put on the canvas reports its path and frame", async () => {
  const { saves, placements, generate } = savingTools();
  const result = await generate.execute("save", {
    ...imageRequest,
    savePath: "./design/assets/hero.png",
    placeOnCanvas: true,
  });
  assert.equal(result.isError, undefined);
  assert.deepEqual(saves, [{ path: "design/assets/hero.png", data: PNG }]);
  assert.deepEqual(placements, [[{ path: "design/assets/hero.png", width: 1, height: 1 }]]);
  const text = resultText(result);
  assert.match(text, /Saved in the workspace as design\/assets\/hero\.png\./);
  assert.match(text, /On the design canvas as frame frame-1\./);
  assert.equal(
    result.content.filter((part) => part.type === "image").length,
    1,
    "the image is still shown in the chat",
  );
});

test("with design mode off the image is saved and the canvas left alone, and a failed save keeps what was paid for", async () => {
  const off = savingTools({ placed: null });
  const kept = await off.generate.execute("off", {
    ...imageRequest,
    savePath: "logo",
    placeOnCanvas: true,
  });
  assert.match(resultText(kept), /Saved in the workspace as logo\.png\.[\s\S]*Design mode is off/);

  const failing = savingTools({
    save: async () => {
      throw new Error("Path is outside the workspace.");
    },
  });
  const failed = await failing.generate.execute("fail", {
    ...imageRequest,
    savePath: "hero.png",
    placeOnCanvas: true,
  });
  assert.equal(failed.isError, undefined);
  assert.deepEqual(failed.usage, usage);
  assert.match(resultText(failed), /Could not save hero\.png: Path is outside the workspace\./);
  assert.deepEqual(failing.placements, [], "nothing unsaved goes on the canvas");
});

test("a save path that could never be written, or a canvas request without one, is refused before the paid request", async () => {
  const { controls, generate } = savingTools();
  for (const savePath of [
    "../outside.png",
    "/Users/person/hero.png",
    "C:\\art\\hero.png",
    "design/../../hero.png",
    "notes.txt",
    ".png",
    "",
    "a\u0000.png",
    ".ssh/id.png",
    ".git/hooks/pre-commit.png",
    "design/.hidden/hero.png",
    "~/hero.png",
    "~\\hero.png",
    "design/hero\u202egnp.png",
    "design/he\u2066ro.png",
    "design/\nhero.png",
    "design/hero\u0085.png",
    // Invisible on the card: a zero-width space and joiner, a soft hyphen, the BOM,
    // the line and paragraph separators, and the Hangul fillers.
    "design/he\u200bro.png",
    "design/he\u200dro.png",
    "design/he\u00adro.png",
    "design/\ufeffhero.png",
    "design/hero\u2028.png",
    "design/hero\u2029.png",
    "design/\u3164/hero.png",
    "design/he\u115fro.png",
    "design/he\u1160ro.png",
    // Drawn as nothing or as a blank: the half-width Hangul filler, a variation selector
    // and the combining grapheme joiner away from any emoji, a tag character, the
    // braille blank and the ideographic space.
    "design/he\uffa0ro.png",
    "design/hero\ufe0f.png",
    "design/he\u034fro.png",
    "design/hero\u{e0041}.png",
    "design/\u2800/hero.png",
    "design/hero\u3000.png",
    // A zero-width joiner counts as part of an emoji only between two emoji.
    "design/\u{1f44d}\u200d.png",
    "design/\u200d\u{1f44d}.png",
    "design/a\u200d\u{1f44d}.png",
    "design/\u{1f44d}\u200d\u200d\u{1f44d}.png",
    // ...and only between emoji drawn as emoji: two symbols drawn as text are not.
    "design/\u00a9\u200d\u00ae.png",
    "design/\u2764\u200d\u{1f525}.png",
    // Spaces other than the ordinary one: no-break, thin, narrow no-break and the Ogham space mark.
    "design/hero\u00a0art.png",
    "design/hero\u2009art.png",
    "design/hero\u202fart.png",
    "design/hero\u1680art.png",
    // Private-use, unassigned and noncharacter code points, a lone surrogate, and the object replacement character.
    "design/hero\ue000.png",
    "design/hero\u{f0000}.png",
    "design/hero\u0378.png",
    "design/hero\uffff.png",
    "design/hero\ud800.png",
    "design/hero\udc00.png",
    "design/hero\ufffc.png",
    // Unicode reserves unassigned blocks as pictographic; they are still unassigned, alone, styled or joined.
    "design/hero\u{1fc00}.png",
    "design/\u{1fffd}.png",
    "design/\u{1f8ff}.png",
    "design/\u{1fc00}\ufe0f.png",
    "design/\u{1fc00}\ufe0f\u200d\u{1fc01}\ufe0f.png",
    // A selector after a skin tone styles nothing: the tone already draws the emoji.
    "design/\u{1f44b}\u{1f3fd}\ufe0f.png",
    "design/\u{1f44b}\u{1f3fd}\ufe0e.png",
    "design/\u{1f468}\u{1f3fd}\ufe0f\u200d\u{1f4bb}.png",
    // A folder or file name that ends in a space.
    "design /hero.png",
    "design/hero ",
    "design/art/hero.png ",
    "design/ /hero.png",
  ]) {
    await assert.rejects(
      generate.execute("bad", { ...imageRequest, savePath }),
      Error,
      JSON.stringify(savePath),
    );
  }
  await assert.rejects(
    generate.execute("canvas", { ...imageRequest, placeOnCanvas: true }),
    /placeOnCanvas needs savePath/,
  );
  assert.equal(controls.imageCalls, 0);
});

test("a save path in any script, or named with emoji sequences, is saved as written", async () => {
  const names = [
    "デザイン/ヒーロー.png",
    "디자인/표지.png",
    "تصميم/غلاف.png",
    "дизайн/обложка.png",
    "设计/封面",
    "design/naïve café.png",
    // A family, a rainbow flag, a heart on fire and a toned hand: emoji joined or styled by joiners and selectors.
    "design/\u{1f468}\u200d\u{1f469}\u200d\u{1f467}.png",
    "design/\u{1f3f3}\ufe0f\u200d\u{1f308}.png",
    "design/\u2764\ufe0f\u200d\u{1f525}.png",
    "design/\u{1f44b}\u{1f3fd}.png",
    // A person at a laptop, a toned one, a runner joined to a symbol styled as emoji, and an ordinary space inside a name.
    "design/\u{1f469}\u200d\u{1f4bb}.png",
    "design/\u{1f469}\u{1f3fd}\u200d\u{1f4bb}.png",
    "design/\u{1f3c3}\u200d\u2640\ufe0f.png",
    "design/my hero.png",
    // A toned thumbs up, and a toned pointing finger whose plain form is drawn as text.
    "design/\u{1f44d}\u{1f3fd}.png",
    "design/\u261d\u{1f3fd}.png",
  ];
  const { saves, generate } = savingTools();
  for (const savePath of names) {
    const result = await generate.execute("ok", { ...imageRequest, savePath });
    assert.equal(result.isError, undefined, JSON.stringify(savePath));
  }
  assert.deepEqual(
    saves.map((save) => save.path),
    names.map((name) => (name.endsWith(".png") ? name : `${name}.png`)),
  );
});

test("savePath and placeOnCanvas exist only for a chat whose host can save and place", async () => {
  const { get, controls } = fixture();
  const parameters = get("generate_image").parameters as { properties: Record<string, unknown> };
  assert.equal("savePath" in parameters.properties, false);
  assert.equal("placeOnCanvas" in parameters.properties, false);
  await assert.rejects(
    get("generate_image").execute("save", { ...imageRequest, savePath: "hero.png" }),
  );
  assert.equal(controls.imageCalls, 0);

  const { models } = fixture();
  const saveOnly = createPiModelTools({
    ...registries(models),
    onImage: async () => {},
    saveImage: async (path) => path,
  }).find((tool) => tool.name === "generate_image")!;
  const saveOnlyParameters = saveOnly.parameters as { properties: Record<string, unknown> };
  assert.equal("savePath" in saveOnlyParameters.properties, true);
  assert.equal("placeOnCanvas" in saveOnlyParameters.properties, false);
});

test("only the file the approval named is replaced; another type or an extra image never overwrites a file", async () => {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "aiden-image-save-")));
  try {
    await fs.mkdir(path.join(root, "design"));
    for (const name of ["hero.png", "hero-2.png", "logo.jpg"])
      await fs.writeFile(path.join(root, "design", name), "old");
    const { controls, models } = fixture();
    const generate = createPiModelTools({
      ...registries(models),
      onImage: async () => {},
      // The real workspace writer, so the test sees what lands on disk.
      saveImage: async (relative, item, signal, options) =>
        writeWorkspaceBinaryFile(root, relative, Buffer.from(item.data, "base64"), {
          ...(signal ? { signal } : {}),
          ...(options ? { replace: options.replace } : {}),
        }),
    }).find((tool) => tool.name === "generate_image")!;
    const read = (name: string) =>
      fs.readFile(path.join(root, "design", name), "utf8").catch(() => "missing");
    const png = Buffer.from(PNG, "base64").toString("utf8");

    controls.imageResult.output = [image, image, image];
    const named = resultText(
      await generate.execute("named", { ...imageRequest, savePath: "design/hero.png" }),
    );
    assert.equal(await read("hero.png"), png, "the named file is replaced");
    assert.equal(
      await read("hero-2.png"),
      "old",
      "an extra image never overwrites a file the approval did not name",
    );
    assert.equal(await read("hero-3.png"), png, "an extra image with a free name is saved");
    assert.match(named, /Saved in the workspace as design\/hero\.png, design\/hero-3\.png\./);
    assert.match(
      named,
      /Did not save design\/hero-2\.png: a file is already there.*Pass that path as savePath to replace it/,
    );

    // A PNG asked for as logo.jpg becomes logo.png, a new file, and logo.jpg stays.
    controls.imageResult.output = [image];
    await generate.execute("swapped", { ...imageRequest, savePath: "design/logo.jpg" });
    assert.equal(await read("logo.jpg"), "old");
    assert.equal(await read("logo.png"), png);
    // An extensionless savePath names no file to replace either.
    const bare = resultText(
      await generate.execute("bare", { ...imageRequest, savePath: "design/hero" }),
    );
    assert.equal(await read("hero.png"), png);
    assert.match(bare, /Did not save design\/hero\.png: a file is already there/);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("the approval names the file that may be replaced and the new files other images become", () => {
  const named = describeImageSave("./design/hero.png");
  assert.match(named, /"design\/hero\.png", replacing any file there/);
  assert.match(named, /"design\/hero\.jpg"/);
  assert.match(named, /"design\/hero-2\.png"/);
  assert.match(named, /never replaces one/);
  const bare = describeImageSave("icons/star");
  assert.doesNotMatch(bare, /replacing/);
  assert.match(bare, /new file "icons\/star\.png"/);
  assert.match(bare, /None of them replaces an existing file/);
});

test("saved file names follow each image's real type and number the extra images", () => {
  assert.deepEqual(imageSavePaths("design/hero.png", ["image/png", "image/jpeg", "image/webp"]), [
    "design/hero.png",
    "design/hero-2.jpg",
    "design/hero-3.webp",
  ]);
  assert.deepEqual(imageSavePaths("photo.jpeg", ["image/jpeg"]), ["photo.jpeg"]);
  // The person's spelling stays when the type matches, so the named file is the one replaced.
  assert.deepEqual(imageSavePaths("Hero.PNG", ["image/png", "image/png"]), [
    "Hero.PNG",
    "Hero-2.PNG",
  ]);
  assert.deepEqual(imageSavePaths("icons/star", ["image/gif"]), ["icons/star.gif"]);
  assert.equal(checkImageSavePath("design\\assets\\hero.webp"), "design/assets/hero.webp");
});
