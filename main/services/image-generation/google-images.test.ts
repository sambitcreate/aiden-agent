import assert from "node:assert/strict";
import test from "node:test";
import type { ImageContent, ImagesContext } from "@earendil-works/pi-ai";
import { IMAGE_ASPECT_RATIOS } from "../../../renderer/shared/image-generation/aspect-ratio.js";
import type { ImageModelAdapter } from "../../../renderer/shared/image-generation/types.js";
import { GOOGLE_IMAGES_API, googleImagesApi } from "./google-images.js";
import {
  fakeFetch,
  imageModel,
  json,
  pngBase64,
  secretFragmentIn,
  straddlingPads,
} from "./test-support.js";

const KEY = "AIzaSySecretGoogleImageKey12345";
type Meta = Extract<ImageModelAdapter, { kind: "google" }>;
const META: Record<string, Meta> = {
  "gemini-2.5-flash-image": {
    kind: "google",
    mode: "gemini",
    maxReferences: 3,
    aspectRatios: IMAGE_ASPECT_RATIOS,
  },
  "gemini-3-pro-image-preview": {
    kind: "google",
    mode: "gemini",
    maxReferences: 14,
    aspectRatios: IMAGE_ASPECT_RATIOS,
    supportsResolution: true,
  },
  "imagen-4.0-generate-001": {
    kind: "google",
    mode: "imagen",
    aspectRatios: ["1:1", "16:9", "9:16", "4:3", "3:4"],
  },
};

const api = (fetchImpl: typeof fetch) => googleImagesApi({ fetch: fetchImpl, metadata: (id) => META[id] });
const model = (id: string, input: ("text" | "image")[] = ["text", "image"]) =>
  imageModel("google", id, GOOGLE_IMAGES_API, input);
const context = (prompt: string, references: ImageContent[] = []): ImagesContext => ({
  input: [{ type: "text", text: prompt }, ...references],
});
const ref: ImageContent = { type: "image", mimeType: "image/png", data: pngBase64(5) };

test("Gemini generateContent sends inline references, aspectRatio, resolution and seed via x-goog-api-key header", async () => {
  const inits: RequestInit[] = [];
  const { fetch, requests } = fakeFetch((_request, init) => {
    inits.push(init);
    return json({
      responseId: "resp-g1",
      candidates: [
        {
          finishReason: "STOP",
          content: {
            parts: [
              { text: "Here is your lighthouse." },
              { inlineData: { mimeType: "image/png", data: pngBase64(1) } },
            ],
          },
        },
      ],
      usageMetadata: { promptTokenCount: 12, candidatesTokenCount: 1290, totalTokenCount: 1302 },
    });
  });

  const result = await api(fetch).generateImages(
    model("gemini-3-pro-image-preview"),
    context("a lighthouse at dusk", [ref]),
    {
      apiKey: KEY,
      metadata: {
        aspectRatio: "16:9",
        resolution: "2k",
        seed: 42,
        // Unsupported by Gemini generateContent; must be ignored cleanly.
        steps: 30,
        guidanceScale: 7.5,
      },
    },
  );

  assert.equal(result.stopReason, "stop", result.errorMessage);
  assert.equal(result.responseId, "resp-g1");
  assert.deepEqual(result.output, [{ type: "image", mimeType: "image/png", data: pngBase64(1) }]);
  assert.equal(result.usage?.input, 12);
  assert.equal(result.usage?.output, 1290);
  assert.equal(result.usage?.totalTokens, 1302);
  assert.equal(result.usage?.cost.total, 0.134);

  assert.equal(requests.length, 1);
  assert.equal(
    requests[0]!.url,
    "https://generativelanguage.googleapis.com/v1beta/models/gemini-3-pro-image-preview:generateContent",
  );
  assert.equal(requests[0]!.url.includes(KEY), false, "API key must never appear in the URL");
  assert.equal(requests[0]!.headers["x-goog-api-key"], KEY);
  assert.equal(inits[0]!.redirect, "error");
  assert.deepEqual(requests[0]!.body, {
    contents: [
      {
        role: "user",
        parts: [
          { text: "a lighthouse at dusk" },
          { inlineData: { mimeType: "image/png", data: ref.data } },
        ],
      },
    ],
    generationConfig: {
      responseModalities: ["TEXT", "IMAGE"],
      imageConfig: { aspectRatio: "16:9", imageSize: "2K" },
      seed: 42,
    },
  });
});

test("Gemini omits imageSize when supportsResolution is absent and honors count > 1", async () => {
  let call = 0;
  const { fetch, requests } = fakeFetch(() => {
    call += 1;
    return json({
      candidates: [{ content: { parts: [{ inlineData: { mimeType: "image/png", data: pngBase64(call) } }] } }],
    });
  });

  const result = await api(fetch).generateImages(model("gemini-2.5-flash-image"), context("a fox"), {
    apiKey: KEY,
    metadata: { count: 3, resolution: "4K", seed: 100 },
  });

  assert.equal(result.stopReason, "stop", result.errorMessage);
  assert.equal(result.output.length, 3);
  assert.equal(result.usage?.cost.total, 0.117);
  assert.equal(requests.length, 3);
  const bodies = requests.map((request) => request.body as { generationConfig: Record<string, unknown> });
  assert.deepEqual(
    bodies.map((body) => body.generationConfig.seed),
    [100, 101, 102],
  );
  assert.equal(bodies[0]!.generationConfig.imageConfig, undefined);
});

test("Imagen predict forwards sampleCount, aspectRatio, seed, negativePrompt and outputFormat", async () => {
  const { fetch, requests } = fakeFetch(() =>
    json({
      predictions: [
        { bytesBase64Encoded: pngBase64(1), mimeType: "image/png" },
        { bytesBase64Encoded: pngBase64(2), mimeType: "image/png" },
      ],
    }),
  );

  const result = await api(fetch).generateImages(model("imagen-4.0-generate-001", ["text"]), context("a red barn"), {
    apiKey: KEY,
    metadata: {
      count: 2,
      aspectRatio: "16:9",
      seed: 77,
      negativePrompt: "blurry, watermark",
      outputFormat: "webp",
    },
  });

  assert.equal(result.stopReason, "stop", result.errorMessage);
  assert.equal(result.output.length, 2);
  assert.equal(result.usage?.cost.total, 0.08);
  assert.equal(
    requests[0]!.url,
    "https://generativelanguage.googleapis.com/v1beta/models/imagen-4.0-generate-001:predict",
  );
  assert.deepEqual(requests[0]!.body, {
    instances: [{ prompt: "a red barn" }],
    parameters: {
      sampleCount: 2,
      aspectRatio: "16:9",
      seed: 77,
      negativePrompt: "blurry, watermark",
      outputOptions: { mimeType: "image/webp" },
    },
  });
});

test("Imagen refuses references and Gemini enforces maxReferences before any network call", async () => {
  const cases: [string, ImageContent[], RegExp][] = [
    ["imagen-4.0-generate-001", [ref], /doesn't accept reference images/u],
    ["gemini-2.5-flash-image", [ref, ref, ref, ref], /at most 3 reference images/u],
  ];
  for (const [id, references, expected] of cases) {
    const { fetch, requests } = fakeFetch(() => json({}, 500));
    const result = await api(fetch).generateImages(model(id), context("edit", references), { apiKey: KEY });
    assert.equal(result.stopReason, "error");
    assert.match(result.errorMessage ?? "", expected);
    assert.equal(requests.length, 0);
  }
});

test("a safety block reports a clear error and keys never leak across error truncation boundaries", async () => {
  const blocked = fakeFetch(() => json({ promptFeedback: { blockReason: "SAFETY" } }));
  const blockedResult = await api(blocked.fetch).generateImages(model("gemini-2.5-flash-image"), context("x"), {
    apiKey: KEY,
  });
  assert.equal(blockedResult.stopReason, "error");
  assert.match(blockedResult.errorMessage ?? "", /SAFETY/u);

  const key = "AIzaSyZq7Xk2Pv9Lm4Tw6Yb";
  for (const pad of straddlingPads(key.length)) {
    const { fetch } = fakeFetch(() => json({ error: { message: `${"x".repeat(pad)}${key} tail` } }, 400));
    const result = await api(fetch).generateImages(model("gemini-2.5-flash-image"), context("x"), { apiKey: key });
    assert.equal(result.stopReason, "error", `pad ${pad}`);
    assert.equal(secretFragmentIn(result.errorMessage ?? "", key), undefined, `pad ${pad}: ${result.errorMessage}`);
  }
});

test("abort signal stops immediately and returns aborted", async () => {
  const controller = new AbortController();
  const { fetch } = fakeFetch((_request, init) => {
    controller.abort();
    return Promise.reject(init.signal?.reason ?? new DOMException("Aborted", "AbortError"));
  });
  const result = await api(fetch).generateImages(model("gemini-2.5-flash-image"), context("x"), {
    apiKey: KEY,
    signal: controller.signal,
  });
  assert.equal(result.stopReason, "aborted");
});

test("Google forwards 21:9, 4:5, and 5:4 on Gemini, omits them on Imagen, and prefers reported USD cost", async () => {
  for (const aspectRatio of ["21:9", "4:5", "5:4"] as const) {
    const { fetch, requests } = fakeFetch(() =>
      json({
        cost_usd: 0.21,
        candidates: [{ content: { parts: [{ inlineData: { mimeType: "image/png", data: pngBase64(1) } }] } }],
      }),
    );
    const result = await api(fetch).generateImages(model("gemini-3-pro-image-preview"), context("panorama"), {
      apiKey: KEY,
      metadata: { aspectRatio },
    });
    assert.equal(result.stopReason, "stop", result.errorMessage);
    assert.equal(
      (requests[0]!.body as { generationConfig: { imageConfig?: { aspectRatio?: string } } }).generationConfig
        .imageConfig?.aspectRatio,
      aspectRatio,
    );
    assert.equal(result.usage?.cost.total, 0.21, "provider-reported cost overrides baseline estimate");
  }

  const imagen = fakeFetch(() => json({ predictions: [{ bytesBase64Encoded: pngBase64(2), mimeType: "image/png" }] }));
  const imagenRes = await api(imagen.fetch).generateImages(model("imagen-4.0-generate-001", ["text"]), context("wide"), {
    apiKey: KEY,
    metadata: { aspectRatio: "21:9" },
  });
  assert.equal(imagenRes.stopReason, "stop", imagenRes.errorMessage);
  assert.equal((imagen.requests[0]!.body as { parameters: { aspectRatio?: string } }).parameters.aspectRatio, undefined);
});
