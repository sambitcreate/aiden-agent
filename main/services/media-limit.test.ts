import assert from "node:assert/strict";
import test from "node:test";
import {
  classifyMediaRejection,
  learnedKeepBytes,
  learnedKeepImages,
  MediaLimitStore,
  mediaRouteForModel,
} from "./media-limit.js";
import { SCREENSHOT_TRIM_LIMITS } from "./screenshot-trimming.js";

const MIB = 1024 * 1024;

function errorMessage(text: string) {
  return { stopReason: "error" as const, errorMessage: text };
}

test("classifyMediaRejection extracts explicit inclusive and exclusive image count caps", () => {
  assert.deepEqual(classifyMediaRejection(errorMessage("Request may contain at most 5 images.")), {
    kind: "image-count",
    maxImages: 5,
  });
  assert.deepEqual(
    classifyMediaRejection(errorMessage("messages: maximum of 20 image blocks per request")),
    { kind: "image-count", maxImages: 20 },
  );
  assert.deepEqual(classifyMediaRejection(errorMessage("Too many images: limit is 4")), {
    kind: "image-count",
    maxImages: 4,
  });
  assert.deepEqual(
    classifyMediaRejection(errorMessage("Request must contain fewer than 10 images.")),
    { kind: "image-count", maxImages: 9 },
  );
  assert.deepEqual(
    classifyMediaRejection(errorMessage("Provider supports up to 3 visual inputs per turn.")),
    { kind: "image-count", maxImages: 3 },
  );
});

test("classifyMediaRejection detects generic image-count rejections and HTTP 413 payload errors", () => {
  assert.deepEqual(classifyMediaRejection(errorMessage("Bad request: too many images in prompt")), {
    kind: "image-count",
  });
  assert.deepEqual(classifyMediaRejection(errorMessage("image count exceeded for this model")), {
    kind: "image-count",
  });
  assert.deepEqual(
    classifyMediaRejection(errorMessage("Anthropic API error (413): request_too_large")),
    { kind: "payload-too-large" },
  );
  assert.deepEqual(classifyMediaRejection(errorMessage("413 Payload Too Large")), {
    kind: "payload-too-large",
  });
  assert.deepEqual(classifyMediaRejection(errorMessage("decoded body exceeds 10485760 bytes")), {
    kind: "payload-too-large",
  });
});

test("classifyMediaRejection ignores non-error messages, rate limits, and unrelated errors", () => {
  assert.equal(
    classifyMediaRejection({ stopReason: "stop", errorMessage: "413 Payload Too Large" }),
    undefined,
  );
  assert.equal(
    classifyMediaRejection(errorMessage("429 Too Many Requests: rate limit exceeded")),
    undefined,
  );
  assert.equal(
    classifyMediaRejection(errorMessage("prompt is too long: 210000 tokens > 200000 maximum")),
    undefined,
  );
});

test("MediaLimitStore shares explicit count caps by route with 25% headroom", () => {
  const store = new MediaLimitStore();
  const routeA = mediaRouteForModel({
    provider: "anthropic",
    id: "claude-sonnet",
    baseUrl: "https://api.anthropic.com/",
  });
  const routeASame = mediaRouteForModel({
    provider: "anthropic",
    id: "claude-sonnet",
    baseUrl: "https://api.anthropic.com",
  });
  const routeB = mediaRouteForModel({
    provider: "anthropic",
    id: "claude-sonnet",
    baseUrl: "https://gateway.example.com/v1",
  });

  const tightened = store.recordRejection(
    "chat-1",
    routeA,
    { kind: "image-count", maxImages: 5 },
    { imageCount: 7, totalBytes: 7 * MIB },
  );
  assert.equal(tightened.maxImages, 5);
  assert.equal(tightened.keepImages, learnedKeepImages(5));
  assert.equal(tightened.keepImages, 3);
  assert.equal(tightened.allowDropAll, true);

  // Another session on the same route (ignoring trailing slash) shares the explicit cap.
  const otherSession = store.limitsFor("chat-2", routeASame);
  assert.equal(otherSession.maxImages, 5);
  assert.equal(otherSession.keepImages, 3);

  // A different baseUrl is a distinct route and keeps default limits.
  assert.deepEqual(store.limitsFor("chat-2", routeB), SCREENSHOT_TRIM_LIMITS);
});

test("MediaLimitStore scopes fallback halved count caps and halved payload byte caps to (session, route) and clears them on compaction", () => {
  const store = new MediaLimitStore();
  const route = mediaRouteForModel({
    provider: "openai",
    id: "gpt-4o",
    baseUrl: "https://api.openai.com/v1",
  });

  // Fallback halved count cap: 6 -> 3 (keepImages = floor(3 * 0.75) = 2).
  const afterCount = store.recordRejection(
    "chat-1",
    route,
    { kind: "image-count" },
    { imageCount: 6, totalBytes: 6 * MIB },
  );
  assert.equal(afterCount.maxImages, 3);
  assert.equal(afterCount.keepImages, 2);
  assert.deepEqual(
    store.limitsFor("chat-2", route),
    SCREENSHOT_TRIM_LIMITS,
    "fallback count cap is scoped to the session",
  );

  // Payload 413 halves the byte trigger from min(currentMaxBytes, sentBytes).
  const after413 = store.recordRejection(
    "chat-1",
    route,
    { kind: "payload-too-large" },
    { imageCount: 4, totalBytes: 8 * MIB },
  );
  assert.equal(after413.maxBytes, 4 * MIB);
  assert.equal(after413.keepBytes, learnedKeepBytes(4 * MIB));
  assert.equal(after413.keepBytes, 3 * MIB);
  assert.deepEqual(
    store.limitsFor("chat-2", route),
    SCREENSHOT_TRIM_LIMITS,
    "payload byte cap is scoped to the session",
  );

  // Also add an explicit route cap to verify clearSession keeps route caps intact.
  store.recordRejection(
    "chat-1",
    route,
    { kind: "image-count", maxImages: 4 },
    { imageCount: 6, totalBytes: 6 * MIB },
  );

  store.clearSession("chat-1");
  const afterClear = store.limitsFor("chat-1", route);
  assert.equal(afterClear.maxImages, 4, "route-level explicit cap survives session compaction");
  assert.equal(afterClear.keepImages, 3);
  assert.equal(
    afterClear.maxBytes,
    SCREENSHOT_TRIM_LIMITS.maxBytes,
    "session-scoped byte cap is cleared after full compaction",
  );
});
