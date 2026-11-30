import assert from "node:assert/strict";
import test from "node:test";
import {
  pickDefaultImageModel,
  type ImageGenerationRequest,
  type ImageModelOption,
} from "../../../renderer/shared/images/port.js";
import { pngBytes } from "../studio-assets/test-fixture.js";
import { createPiImageGenerationPort, type ImageOperationUsage } from "./image-port.js";
import { fakeImageModels, type FakeImageReply } from "./test-fixture.js";

const NANO = "google/gemini-3.1-flash-image";

function port(reply?: (index: number) => FakeImageReply, models?: NonNullable<Parameters<typeof fakeImageModels>[0]>["models"]) {
  const fake = fakeImageModels({ ...(models ? { models } : {}), ...(reply ? { reply: (_call, index) => reply(index) } : {}) });
  const usage: ImageOperationUsage[] = [];
  const instance = createPiImageGenerationPort({
    models: fake.models,
    providerLabel: (id) => (id === "openrouter" ? "OpenRouter" : id),
    onUsage: async (record) => {
      usage.push(record);
    },
  });
  return { ...fake, usage, port: instance };
}
const request = (overrides: Partial<ImageGenerationRequest> = {}): ImageGenerationRequest => ({
  provider: "openrouter",
  model: NANO,
  prompt: "A red bicycle at dawn",
  references: [],
  signal: new AbortController().signal,
  ...overrides,
});

test("listModels lists configured image models and hides auto routers", async () => {
  const { port: images } = port(undefined, [
    { id: "openrouter/auto", name: "Auto Router" },
    { id: "openrouter/auto-beta", name: "Auto Beta" },
    { id: NANO, name: "Google: Nano Banana 2 (Gemini 3.1 Flash Image)" },
    { id: "black-forest-labs/flux.2-pro", name: "FLUX.2 Pro", input: ["text"] },
  ]);
  assert.deepEqual(await images.listModels(), [
    { provider: "openrouter", providerLabel: "OpenRouter", model: "black-forest-labs/flux.2-pro", label: "FLUX.2 Pro", acceptsReferences: false, textOutput: true },
    { provider: "openrouter", providerLabel: "OpenRouter", model: NANO, label: "Google: Nano Banana 2 (Gemini 3.1 Flash Image)", acceptsReferences: true, maxReferences: 14, textOutput: true },
  ]);
});

test("a model's own reference limit is listed and enforced before anything is sent", async () => {
  const fake = port(undefined, [{ id: "editor", maxReferences: 1 }, { id: NANO, maxReferences: 9 }, { id: "huge", maxReferences: 20 }]);
  assert.deepEqual(
    (await fake.port.listModels()).map(({ model, maxReferences }) => [model, maxReferences]),
    [["editor", 1], [NANO, 9], ["huge", 14]],
    "honors model limit up to MAX_IMAGE_REFERENCES (14)",
  );
  const reference = { mimeType: "image/png", bytes: pngBytes(8, 8, 1) };
  const refused = await fake.port.preflight(request({ model: "editor", references: [reference, reference] }));
  assert.deepEqual(
    refused.kind === "failed" ? [refused.code, refused.message] : refused.kind,
    ["references-unsupported", "This image request has 2 reference images. This model accepts at most 1."],
  );
  const ready = await fake.port.preflight(request({ model: "editor", references: [reference] }));
  assert.equal(ready.kind, "ready");
  assert.equal(fake.calls.length, 0, "a passed preflight still sends nothing");
  assert.equal(ready.kind === "ready" ? (await ready.send()).kind : "", "images");
  assert.equal(fake.calls.length, 1);
});

test("listModels lists nothing, rather than failing, when the image registry cannot load", async () => {
  const fake = fakeImageModels();
  const images = createPiImageGenerationPort({
    models: fake.models,
    providerLabel: (id) => id,
    prepare: async () => {
      throw new Error("image settings unreadable");
    },
  });
  assert.deepEqual(await images.listModels(), []);
});

test("listModels marks the Settings default and names each model's maker", async () => {
  const fake = fakeImageModels({ models: [{ id: NANO, name: "Nano Banana 2" }, { id: "black-forest-labs/flux.2-pro", name: "FLUX.2 Pro" }] });
  const images = createPiImageGenerationPort({
    models: fake.models,
    providerLabel: (id) => id,
    defaultModel: async () => ({ provider: "openrouter", id: "black-forest-labs/flux.2-pro" }),
    maker: (_provider, id) => (id.startsWith("google/") ? "google" : undefined),
  });
  const listed = await images.listModels();
  assert.deepEqual(
    listed.map(({ model, isDefault, maker }) => ({ model, isDefault, maker })),
    [
      { model: "black-forest-labs/flux.2-pro", isDefault: true, maker: undefined },
      { model: NANO, isDefault: undefined, maker: "google" },
    ],
  );
  assert.deepEqual(pickDefaultImageModel(listed), { provider: "openrouter", id: "black-forest-labs/flux.2-pro" });

  const brokenDefault = createPiImageGenerationPort({
    models: fake.models,
    providerLabel: (id) => id,
    defaultModel: async () => {
      throw new Error("settings unreadable");
    },
  });
  assert.equal((await brokenDefault.listModels()).length, 2, "a failed default lookup still lists models");
});

test("one generate is one provider call with maxRetries 0 and one usage record", async () => {
  const fake = port();
  const result = await fake.port.generate(request());
  assert.equal(result.kind, "images");
  assert.equal(result.kind === "images" ? result.images.length : 0, 1);
  assert.deepEqual(
    result.kind === "images" ? result.images.map(({ mimeType, width, height }) => ({ mimeType, width, height })) : [],
    [{ mimeType: "image/png", width: 16, height: 16 }],
  );
  assert.equal(fake.calls.length, 1);
  assert.equal(fake.calls[0]?.prompt, "A red bicycle at dawn");
  assert.equal(fake.calls[0]?.options?.maxRetries, 0);
  assert.equal(fake.usage.length, 1);
  assert.deepEqual(Object.keys(fake.usage[0]!).sort(), ["model", "modelLabel", "provider", "providerLabel", "status", "usage"]);
  assert.equal(fake.usage[0]?.status, "completed");
  assert.equal(fake.usage[0]?.usage?.cost.total, 0.039);
});

test("references reach the provider up to MAX_IMAGE_REFERENCES (14), and text-only or oversized batches fail unsent", async () => {
  const fake = port(undefined, [{ id: NANO }, { id: "flux", input: ["text"] }]);
  const reference = { mimeType: "image/png", bytes: pngBytes(8, 8, 1) };
  await fake.port.generate(request({ references: [reference, reference] }));
  assert.equal(fake.calls[0]?.references, 2);
  const fourteen = await fake.port.generate(request({ references: Array.from({ length: 14 }, () => reference) }));
  assert.equal(fourteen.kind, "images");
  assert.equal(fake.calls[1]?.references, 14);
  const refused = await fake.port.generate(request({ model: "flux", references: [reference] }));
  assert.deepEqual(refused.kind === "failed" ? refused.code : refused.kind, "references-unsupported");
  const oversized = await fake.port.generate(request({ references: Array.from({ length: 15 }, () => reference) }));
  assert.deepEqual(
    oversized.kind === "failed" ? [oversized.code, oversized.message] : oversized.kind,
    ["references-unsupported", "This image request has 15 reference images. Aiden sends at most 14."],
  );
  assert.equal(fake.calls.length, 2);
  assert.equal(fake.usage.length, 2);
});

test("provider errors and aborts are outcomes, accounted exactly once", async () => {
  const fake = port((index) => (index === 0 ? { kind: "error", message: "Rate limited (429)" } : { kind: "hold" }));
  const failed = await fake.port.generate(request());
  assert.deepEqual(failed.kind === "failed" ? [failed.code, failed.message] : [], ["provider-error", "Rate limited (429)"]);
  const controller = new AbortController();
  const pending = fake.port.generate(request({ signal: controller.signal }));
  while (fake.calls.length < 2) await new Promise((resolve) => setImmediate(resolve));
  controller.abort();
  const aborted = await pending;
  assert.equal(aborted.kind === "failed" ? aborted.code : aborted.kind, "aborted");
  assert.deepEqual(fake.usage.map((record) => record.status), ["failed", "cancelled"]);
});

test("more than four images are truncated, not failed; undecodable output is output-invalid", async () => {
  const fake = port((index) => (index === 0 ? { kind: "images", count: 6 } : { kind: "images", data: "AAAA" }));
  const many = await fake.port.generate(request());
  assert.deepEqual(many.kind === "images" ? [many.images.length, many.truncated] : [], [4, true]);
  const broken = await fake.port.generate(request());
  assert.equal(broken.kind === "failed" ? broken.code : broken.kind, "output-invalid");
  assert.deepEqual(fake.usage.map((record) => record.status), ["completed", "completed"]);
});

test("unsupported image types are dropped before the four-image cap, so valid images are kept", async () => {
  const fake = port(() => ({ kind: "images", count: 5, mimeTypes: ["image/gif", "image/gif", "image/gif", "image/gif", "image/png"] }));
  const result = await fake.port.generate(request());
  assert.deepEqual(
    result.kind === "images" ? [result.images.map((image) => image.mimeType), result.truncated] : result,
    [["image/png"], true],
  );
});

test("a reply with text and no images surfaces the model's words on one bounded line", async () => {
  const fake = port((index) =>
    index === 0
      ? { kind: "images", count: 0, text: "I can't create that image.\n\nIt depicts a real person." }
      : { kind: "images", count: 0, text: "x".repeat(1_000) },
  );
  const refused = await fake.port.generate(request());
  assert.deepEqual(
    refused.kind === "failed" ? [refused.code, refused.message] : refused,
    ["output-invalid", "The model returned no images. It said: “I can't create that image. It depicts a real person.”"],
  );
  const long = await fake.port.generate(request());
  assert.ok(long.kind === "failed" && long.message.length < 340 && long.message.endsWith("…”"));
  assert.deepEqual(fake.usage.map((record) => record.status), ["completed", "completed"], "the paid call is still accounted");
});

test("unknown and auto-router models are refused without a request", async () => {
  const fake = port(undefined, [{ id: NANO }, { id: "openrouter/auto" }]);
  for (const model of ["openrouter/auto", "missing/model"]) {
    const result = await fake.port.generate(request({ model }));
    assert.equal(result.kind === "failed" ? result.code : result.kind, "unknown-model");
  }
  assert.equal(fake.calls.length, 0);
  assert.equal(fake.usage.length, 0);
});

test("the default model is the Settings default, else Nano Banana 2, else the first available", () => {
  const option = (provider: string, model: string, isDefault?: boolean): ImageModelOption =>
    ({ provider, providerLabel: provider, model, label: model, acceptsReferences: true, textOutput: true, ...(isDefault ? { isDefault } : {}) });
  assert.deepEqual(
    pickDefaultImageModel([option("openrouter", NANO), option("fal", "fal-ai/flux/schnell", true)]),
    { provider: "fal", id: "fal-ai/flux/schnell" },
  );
  assert.deepEqual(pickDefaultImageModel([option("openrouter", "flux"), option("openrouter", NANO)]), { provider: "openrouter", id: NANO });
  assert.deepEqual(pickDefaultImageModel([option("openrouter", "flux")]), { provider: "openrouter", id: "flux" });
  assert.equal(pickDefaultImageModel([]), undefined);
});

test("a finished result wins over an abort observed later, and a failing accounting hook never hides it", async () => {
  const controller = new AbortController();
  const fake = fakeImageModels({
    reply: () => {
      controller.abort();
      return { kind: "images" };
    },
  });
  const images = createPiImageGenerationPort({
    models: fake.models,
    providerLabel: (id) => id,
    onUsage: async () => {
      throw new Error("usage store closed");
    },
  });
  const result = await images.generate(request({ signal: controller.signal }));
  assert.equal(result.kind, "images");
  assert.equal(result.kind === "images" ? result.images.length : 0, 1);
});

test("listing hydrates the offline registry first and gives up when the caller aborts", async () => {
  const order: string[] = [];
  const fake = fakeImageModels();
  const images = createPiImageGenerationPort({
    models: fake.models,
    providerLabel: (id) => id,
    prepare: async () => {
      order.push("prepare");
    },
  });
  assert.equal((await images.listModels()).length, 1);
  assert.deepEqual(order, ["prepare"]);
  const stopped = new AbortController();
  stopped.abort();
  await assert.rejects(images.listModels(stopped.signal));
});

test("generation parameters are forwarded via metadata and OpenRouter requests honour their timeout", async () => {
  let receivedOptions: Record<string, unknown> | undefined;
  const fake = fakeImageModels({
    reply: () => ({ kind: "images" }),
  });
  const origGenerate = fake.models.generateImages.bind(fake.models);
  const models = {
    getAvailableOfType: fake.models.getAvailableOfType.bind(fake.models),
    getModelOfType: fake.models.getModelOfType.bind(fake.models),
    generateImages: (model: any, context: any, opts: any) => {
      receivedOptions = opts;
      return origGenerate(model, context, opts);
    },
  };
  const images = createPiImageGenerationPort({ models, providerLabel: (id) => id });
  const result = await images.generate(
    request({
      aspectRatio: "16:9",
      count: 2,
      resolution: "2K",
      seed: 123,
      negativePrompt: "low quality",
      guidanceScale: 7.5,
      steps: 28,
      outputFormat: "webp",
      quality: "high",
    }),
  );
  assert.equal(result.kind, "images");
  assert.deepEqual(receivedOptions?.metadata, {
    aspectRatio: "16:9",
    count: 2,
    resolution: "2K",
    seed: 123,
    negativePrompt: "low quality",
    guidanceScale: 7.5,
    steps: 28,
    outputFormat: "webp",
    quality: "high",
  });
  assert.equal(typeof receivedOptions?.timeoutMs, "number");

  // Explicit OpenRouter timeout aborts a hanging provider and reports provider-error (not user abort).
  const hanging = fakeImageModels({ reply: () => ({ kind: "hold" }) });
  const timedPort = createPiImageGenerationPort({
    models: hanging.models,
    providerLabel: (id) => id,
    openRouterTimeoutMs: 20,
  });
  const timedOut = await timedPort.generate(request());
  assert.equal(timedOut.kind, "failed");
  if (timedOut.kind === "failed") {
    assert.equal(timedOut.code, "provider-error");
    assert.match(timedOut.message, /timed out/u);
  }
});

test("estimateCost returns curated USD estimates across all 5 providers and undefined for unknown models", () => {
  const { port: images } = port();
  assert.deepEqual(images.estimateCost({ provider: "google", model: "gemini-2.5-flash-image", count: 2 }), {
    usd: 0.078,
    kind: "estimated",
  });
  assert.deepEqual(images.estimateCost({ provider: "openai", model: "gpt-image-1", quality: "high", count: 2 }), {
    usd: 0.334,
    kind: "estimated",
  });
  assert.deepEqual(images.estimateCost({ provider: "fal", model: "fal-ai/flux/schnell", count: 4 }), {
    usd: 0.012,
    kind: "estimated",
  });
  assert.deepEqual(images.estimateCost({ provider: "replicate", model: "google/nano-banana-pro", resolution: "4K" }), {
    usd: 0.24,
    kind: "estimated",
  });
  assert.deepEqual(images.estimateCost({ provider: "openrouter", model: NANO, count: 1 }), {
    usd: 0.067,
    kind: "estimated",
  });
  assert.equal(images.estimateCost({ provider: "fal", model: "acme/custom-unlisted-model" }), undefined);
});
