import assert from "node:assert/strict";
import test from "node:test";
import type { ImageContent, ImagesContext } from "@earendil-works/pi-ai";
import type { ImageModelAdapter } from "../../../renderer/shared/image-generation/types.js";
import { OPENAI_IMAGES_API, openaiImagesApi } from "./openai-images.js";
import {
  bytes,
  fakeFetch,
  imageModel,
  json,
  png,
  pngBase64,
  secretFragmentIn,
  straddlingPads,
} from "./test-support.js";

const KEY = "sk-proj-secret-openai-image-key";
type Meta = Extract<ImageModelAdapter, { kind: "openai" }>;
const META: Record<string, Meta> = {
  "gpt-image-1": { kind: "openai", family: "gpt-image", maxReferences: 3 },
  "gpt-image-1-mini": { kind: "openai", family: "gpt-image", maxReferences: 14 },
  "dall-e-3": { kind: "openai", family: "dall-e-3" },
};

const api = (fetchImpl: typeof fetch) => openaiImagesApi({ fetch: fetchImpl, metadata: (id) => META[id] });
const model = (id: string, input: ("text" | "image")[] = ["text", "image"]) =>
  imageModel("openai", id, OPENAI_IMAGES_API, input);
const context = (prompt: string, references: ImageContent[] = []): ImagesContext => ({
  input: [{ type: "text", text: prompt }, ...references],
});
const ref: ImageContent = { type: "image", mimeType: "image/png", data: pngBase64(5) };

test("gpt-image-1 sends generations JSON with count, mapped aspect ratio size, quality and output_format", async () => {
  const inits: RequestInit[] = [];
  const { fetch, requests } = fakeFetch((_request, init) => {
    inits.push(init);
    return json({
      data: [{ b64_json: pngBase64(1) }, { b64_json: pngBase64(2) }],
      usage: { input_tokens: 15, output_tokens: 120, total_tokens: 135 },
    });
  });

  const result = await api(fetch).generateImages(model("gpt-image-1"), context("a cozy cabin"), {
    apiKey: KEY,
    metadata: {
      count: 2,
      aspectRatio: "16:9",
      quality: "high",
      outputFormat: "webp",
      // Unsupported by OpenAI; must be ignored cleanly.
      steps: 25,
      seed: 9,
    },
  });

  assert.equal(result.stopReason, "stop", result.errorMessage);
  assert.equal(result.output.length, 2);
  assert.equal(result.usage?.totalTokens, 135);
  assert.equal(result.usage?.cost.total, 0.334);
  assert.equal(requests[0]!.url, "https://api.openai.com/v1/images/generations");
  assert.equal(requests[0]!.headers.authorization, `Bearer ${KEY}`);
  assert.equal(inits[0]!.redirect, "error");
  assert.deepEqual(requests[0]!.body, {
    model: "gpt-image-1",
    prompt: "a cozy cabin",
    n: 2,
    size: "1536x1024",
    quality: "high",
    output_format: "webp",
  });
});

test("gpt-image-1 switches to multipart /v1/images/edits when reference images are present", async () => {
  const single = fakeFetch(() => json({ data: [{ b64_json: pngBase64(3) }] }));
  const editedSingle = await api(single.fetch).generateImages(model("gpt-image-1"), context("add snow", [ref]), {
    apiKey: KEY,
    metadata: { aspectRatio: "9:16", quality: "medium", outputFormat: "png" },
  });
  assert.equal(editedSingle.stopReason, "stop", editedSingle.errorMessage);
  assert.equal(single.requests[0]!.url, "https://api.openai.com/v1/images/edits");
  assert.ok(single.requests[0]!.body instanceof FormData);
  const singleForm = single.requests[0]!.body as FormData;
  assert.equal(singleForm.get("model"), "gpt-image-1");
  assert.equal(singleForm.get("prompt"), "add snow");
  assert.equal(singleForm.get("size"), "1024x1536");
  assert.equal(singleForm.get("quality"), "medium");
  assert.equal(singleForm.get("output_format"), "png");
  assert.ok(singleForm.get("image") instanceof Blob);

  const multi = fakeFetch(() => json({ data: [{ b64_json: pngBase64(4) }] }));
  const editedMulti = await api(multi.fetch).generateImages(model("gpt-image-1"), context("merge both", [ref, ref]), {
    apiKey: KEY,
    metadata: { count: 2 },
  });
  assert.equal(editedMulti.stopReason, "stop", editedMulti.errorMessage);
  const multiForm = multi.requests[0]!.body as FormData;
  assert.equal(multiForm.get("n"), "2");
  assert.equal(multiForm.getAll("image[]").length, 2);
});

test("dall-e-3 uses b64_json, maps aspect ratios to 1792x1024/1024x1792, loops for count > 1 and refuses references", async () => {
  let call = 0;
  const { fetch, requests } = fakeFetch(() => {
    call += 1;
    return json({ data: [{ b64_json: pngBase64(call) }] });
  });

  const result = await api(fetch).generateImages(model("dall-e-3", ["text"]), context("an origami crane"), {
    apiKey: KEY,
    metadata: { count: 2, aspectRatio: "16:9", quality: "hd" },
  });

  assert.equal(result.stopReason, "stop", result.errorMessage);
  assert.equal(result.output.length, 2);
  assert.equal(result.usage?.cost.total, 0.24);
  assert.equal(requests.length, 2);
  assert.deepEqual(requests[0]!.body, {
    model: "dall-e-3",
    prompt: "an origami crane",
    n: 1,
    response_format: "b64_json",
    size: "1792x1024",
    quality: "hd",
  });

  const refused = fakeFetch(() => json({}, 500));
  const withRefs = await api(refused.fetch).generateImages(model("dall-e-3", ["text"]), context("edit", [ref]), {
    apiKey: KEY,
  });
  assert.equal(withRefs.stopReason, "error");
  assert.match(withRefs.errorMessage ?? "", /doesn't accept reference images/u);
  assert.equal(refused.requests.length, 0);
});

test("URL outputs are only downloaded from OpenAI's allowlisted blob host without credentials", async () => {
  const allowedUrl = "https://oaidalleapiprodscus.blob.core.windows.net/private/out.png";
  const ok = fakeFetch((request) =>
    request.url === allowedUrl ? bytes(png(6)) : json({ data: [{ url: allowedUrl }] }),
  );
  const okResult = await api(ok.fetch).generateImages(model("gpt-image-1"), context("a wave"), { apiKey: KEY });
  assert.equal(okResult.stopReason, "stop", okResult.errorMessage);
  const download = ok.requests.find((request) => request.url === allowedUrl);
  assert.equal(download?.headers.authorization, undefined);

  const foreign = fakeFetch(() => json({ data: [{ url: "https://evil.example/out.png" }] }));
  const badResult = await api(foreign.fetch).generateImages(model("gpt-image-1"), context("a wave"), { apiKey: KEY });
  assert.equal(badResult.stopReason, "error");
  assert.match(badResult.errorMessage ?? "", /unexpected address/u);
  assert.equal(foreign.requests.length, 1);
});

test("keys never leak across error truncation boundaries and abort returns aborted", async () => {
  const key = "sk-proj-Zq7Xk2Pv9Lm4Tw6";
  for (const pad of straddlingPads(key.length)) {
    const { fetch } = fakeFetch(() => json({ error: { message: `${"x".repeat(pad)}${key} tail` } }, 400));
    const result = await api(fetch).generateImages(model("gpt-image-1"), context("x"), { apiKey: key });
    assert.equal(result.stopReason, "error", `pad ${pad}`);
    assert.equal(secretFragmentIn(result.errorMessage ?? "", key), undefined, `pad ${pad}: ${result.errorMessage}`);
  }

  const controller = new AbortController();
  const { fetch } = fakeFetch((_request, init) => {
    controller.abort();
    return Promise.reject(init.signal?.reason ?? new DOMException("Aborted", "AbortError"));
  });
  const aborted = await api(fetch).generateImages(model("gpt-image-1"), context("x"), {
    apiKey: KEY,
    signal: controller.signal,
  });
  assert.equal(aborted.stopReason, "aborted");
});

test("OpenAI maps 21:9 and 5:4 to landscape and 4:5 to portrait, and honors provider-reported cost", async () => {
  const cases: [string, "21:9" | "4:5" | "5:4", string][] = [
    ["gpt-image-1", "21:9", "1536x1024"],
    ["gpt-image-1", "5:4", "1536x1024"],
    ["gpt-image-1", "4:5", "1024x1536"],
    ["dall-e-3", "21:9", "1792x1024"],
    ["dall-e-3", "5:4", "1792x1024"],
    ["dall-e-3", "4:5", "1024x1792"],
  ];
  for (const [id, aspectRatio, expectedSize] of cases) {
    const { fetch, requests } = fakeFetch(() => json({ data: [{ b64_json: pngBase64(1) }] }));
    const result = await api(fetch).generateImages(
      model(id, id === "dall-e-3" ? ["text"] : ["text", "image"]),
      context("cityscape"),
      { apiKey: KEY, metadata: { aspectRatio } },
    );
    assert.equal(result.stopReason, "stop", `${id} ${aspectRatio}: ${result.errorMessage}`);
    assert.equal((requests[0]!.body as { size?: string }).size, expectedSize, `${id} ${aspectRatio}`);
  }

  const reported = fakeFetch(() => json({ cost_usd: 0.095, data: [{ b64_json: pngBase64(2) }] }));
  const res = await api(reported.fetch).generateImages(model("gpt-image-1"), context("cityscape"), { apiKey: KEY });
  assert.equal(res.stopReason, "stop");
  assert.equal(res.usage?.cost.total, 0.095);
});
