import assert from "node:assert/strict";
import test from "node:test";
import {
  CURATED_FAL_IMAGE_MODELS,
  CURATED_GOOGLE_IMAGE_MODELS,
  CURATED_OPENAI_IMAGE_MODELS,
  CURATED_REPLICATE_IMAGE_MODELS,
} from "../../../renderer/shared/image-generation/catalog.js";
import { estimateImageRequestUsd } from "./pricing.js";

test("direct Google models return expected per-image baselines and scale by count and resolution", () => {
  assert.equal(estimateImageRequestUsd({ provider: "google", model: "gemini-2.5-flash-image" }), 0.039);
  assert.equal(estimateImageRequestUsd({ provider: "google", model: "gemini-2.5-flash-image", count: 3 }), 0.117);
  assert.equal(estimateImageRequestUsd({ provider: "google", model: "gemini-3-pro-image-preview", resolution: "2K" }), 0.134);
  assert.equal(estimateImageRequestUsd({ provider: "google", model: "gemini-3-pro-image-preview", resolution: "4K", count: 2 }), 0.48);
  assert.equal(estimateImageRequestUsd({ provider: "google", model: "imagen-3.0-generate-002" }), 0.03);
  assert.equal(estimateImageRequestUsd({ provider: "google", model: "imagen-4.0-generate-001", count: 2 }), 0.08);
  assert.equal(estimateImageRequestUsd({ provider: "google", model: "imagen-4.0-ultra-generate-001" }), 0.06);
});

test("direct OpenAI models honor quality tiers, DALL-E 3 size tiers, and count", () => {
  assert.equal(estimateImageRequestUsd({ provider: "openai", model: "gpt-image-1", quality: "low" }), 0.011);
  assert.equal(estimateImageRequestUsd({ provider: "openai", model: "gpt-image-1", quality: "medium" }), 0.042);
  assert.equal(estimateImageRequestUsd({ provider: "openai", model: "gpt-image-1", quality: "high", count: 2 }), 0.334);
  assert.equal(estimateImageRequestUsd({ provider: "openai", model: "gpt-image-1-mini", quality: "low" }), 0.005);
  assert.equal(estimateImageRequestUsd({ provider: "openai", model: "gpt-image-1-mini" }), 0.011);
  assert.equal(estimateImageRequestUsd({ provider: "openai", model: "gpt-image-1-mini", quality: "hd" }), 0.036);
  assert.equal(estimateImageRequestUsd({ provider: "openai", model: "dall-e-3", quality: "standard" }), 0.04);
  assert.equal(estimateImageRequestUsd({ provider: "openai", model: "dall-e-3", quality: "hd" }), 0.08);
  assert.equal(estimateImageRequestUsd({ provider: "openai", model: "dall-e-3", quality: "hd", size: "1792x1024" }), 0.12);
});

test("every curated model across Google, OpenAI, fal, and Replicate has a positive baseline estimate", () => {
  for (const entry of [
    ...CURATED_GOOGLE_IMAGE_MODELS,
    ...CURATED_OPENAI_IMAGE_MODELS,
    ...CURATED_FAL_IMAGE_MODELS,
    ...CURATED_REPLICATE_IMAGE_MODELS,
  ]) {
    const usd = estimateImageRequestUsd({ provider: entry.provider, model: entry.id });
    assert.ok(typeof usd === "number" && Number.isFinite(usd) && usd > 0, `${entry.provider}/${entry.id}: ${usd}`);
    const batch = estimateImageRequestUsd({ provider: entry.provider, model: entry.id, count: 4 });
    assert.equal(batch, Math.round(usd * 4 * 1_000_000) / 1_000_000, `${entry.provider}/${entry.id} x4`);
  }
});

test("unknown custom models, unknown providers, and invalid counts return undefined", () => {
  assert.equal(estimateImageRequestUsd({ provider: "fal", model: "custom-org/unknown-model" }), undefined);
  assert.equal(estimateImageRequestUsd({ provider: "replicate", model: "acme/unlisted-painter" }), undefined);
  assert.equal(estimateImageRequestUsd({ provider: "google", model: "custom-google-model" }), undefined);
  assert.equal(estimateImageRequestUsd({ provider: "openai", model: "custom-openai-model" }), undefined);
  assert.equal(estimateImageRequestUsd({ provider: "unknown-provider", model: "gpt-image-1" }), undefined);
  assert.equal(estimateImageRequestUsd({ provider: "openai", model: "gpt-image-1", count: 0 }), undefined);
  assert.equal(estimateImageRequestUsd({ provider: "openai", model: "gpt-image-1", count: -2 }), undefined);
});
