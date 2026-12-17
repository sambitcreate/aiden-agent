import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import * as path from "node:path";
import test from "node:test";
import type { Message } from "@earendil-works/pi-ai";
import {
  classifyMediaRejection,
  learnedKeepBytes,
  learnedKeepImages,
  MediaLimitStore,
  mediaRouteForModel,
} from "./media-limit.js";
import { createMediaLimitPersistence } from "./media-limit-persistence.js";
import {
  measureInlineMedia,
  SCREENSHOT_TRIM_LIMITS,
  trimScreenshots,
} from "./screenshot-trimming.js";

const MIB = 1024 * 1024;

function errorMessage(text: string) {
  return { stopReason: "error" as const, errorMessage: text };
}

function imageMessage(data: string): Message {
  return {
    role: "user",
    content: [
      { type: "text", text: "Look." },
      { type: "image", data, mimeType: "image/png" },
    ],
    timestamp: 1,
  } as Message;
}

function carried(messages: readonly Message[]): string[] {
  return messages.flatMap((message) =>
    message.role === "user" && Array.isArray(message.content)
      ? message.content.flatMap((part) => (part.type === "image" ? [part.data] : []))
      : [],
  );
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

test("classifyMediaRejection distinguishes per-message caps and never learns a zero bound", () => {
  assert.deepEqual(
    classifyMediaRejection(errorMessage("Each request may contain at most 1 image per message.")),
    { kind: "image-count", maxImages: 1, scope: "message" },
  );
  assert.deepEqual(classifyMediaRejection(errorMessage("Request may contain at most 0 images.")), {
    kind: "image-count",
  });
  assert.deepEqual(
    classifyMediaRejection(errorMessage("Request must contain fewer than 1 image.")),
    {
      kind: "image-count",
    },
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

test("classifyMediaRejection ignores non-error messages, rate limits, context overflows, and unrelated errors", () => {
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
  assert.equal(
    classifyMediaRejection(
      errorMessage("Anthropic API error (413): prompt is too long: 210000 tokens > 200000 maximum"),
    ),
    undefined,
    "a token/context overflow 413 must not be treated as an image payload limit",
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
  assert.notEqual(tightened.allowDropAll, true, "a count cap must not allow dropping all images");

  // Another session on the same route (ignoring trailing slash) shares the explicit cap.
  const otherSession = store.limitsFor("chat-2", routeASame);
  assert.equal(otherSession.maxImages, 5);
  assert.equal(otherSession.keepImages, 3);
  assert.notEqual(otherSession.allowDropAll, true);

  // A different baseUrl is a distinct route and keeps default limits.
  assert.deepEqual(store.limitsFor("chat-2", routeB), SCREENSHOT_TRIM_LIMITS);
});

test("explicit count caps require a matching sent count, ratchet on repeats, and can be re-learned", () => {
  const store = new MediaLimitStore();
  const route = mediaRouteForModel({ provider: "openai", id: "gpt-4o", baseUrl: "https://a.test" });

  // Error claims "at most 5 images" but only 2 were sent: not a valid request total cap.
  store.recordRejection(
    "chat-1",
    route,
    { kind: "image-count", maxImages: 5 },
    { imageCount: 2, totalBytes: 2 * MIB },
  );
  assert.deepEqual(store.limitsFor("chat-2", route), SCREENSHOT_TRIM_LIMITS);
  assert.equal(store.limitsFor("chat-1", route).maxImages, 1, "falls back to halving sent count");

  const clean = new MediaLimitStore();
  const first = clean.recordRejection(
    "chat-1",
    route,
    { kind: "image-count", maxImages: 5 },
    { imageCount: 6, totalBytes: 6 * MIB },
  );
  assert.equal(first.maxImages, 5);
  // A repeated identical cap proves 5 still rejected; ratchet down instead of aborting.
  const repeated = clean.recordRejection(
    "chat-1",
    route,
    { kind: "image-count", maxImages: 5 },
    { imageCount: 6, totalBytes: 6 * MIB },
  );
  assert.equal(repeated.maxImages, 4);
  // A new, validated lower cap re-learns the route bound.
  const relearned = clean.recordRejection(
    "chat-1",
    route,
    { kind: "image-count", maxImages: 2 },
    { imageCount: 4, totalBytes: 4 * MIB },
  );
  assert.equal(relearned.maxImages, 2);
  assert.equal(clean.limitsFor("chat-2", route).maxImages, 2);
});

test("per-message count caps do not become route-wide request totals", () => {
  const store = new MediaLimitStore();
  const route = mediaRouteForModel({ provider: "openai", id: "gpt-4o", baseUrl: "https://b.test" });
  const rejection = classifyMediaRejection(
    errorMessage("Request may contain at most 1 image per message."),
  );
  assert.ok(rejection);
  const tuned = store.recordRejection("chat-1", route, rejection, {
    imageCount: 6,
    totalBytes: 6 * MIB,
  });
  assert.equal(tuned.maxImages, 3, "falls back to a session-scoped halved request cap");
  assert.deepEqual(
    store.limitsFor("chat-2", route),
    SCREENSHOT_TRIM_LIMITS,
    "another chat on the route keeps its default request budget",
  );
});

test("learned zero caps are rejected and never disable images process-wide", () => {
  const store = new MediaLimitStore();
  const route = mediaRouteForModel({ provider: "openai", id: "gpt-4o", baseUrl: "https://z.test" });
  const rejection = classifyMediaRejection(errorMessage("Request may contain at most 0 images."));
  assert.ok(rejection);
  const tuned = store.recordRejection("chat-1", route, rejection, {
    imageCount: 6,
    totalBytes: 6 * MIB,
  });
  assert.equal(tuned.maxImages, 3);
  assert.equal(store.limitsFor("chat-2", route).maxImages, SCREENSHOT_TRIM_LIMITS.maxImages);
});

test("MediaLimitStore scopes fallback halved count caps to (session, route) and shares route byte caps", () => {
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

  // Payload 413 halves the route byte trigger from min(currentMaxBytes, sentBytes).
  const after413 = store.recordRejection(
    "chat-1",
    route,
    { kind: "payload-too-large" },
    { imageCount: 4, totalBytes: 8 * MIB },
  );
  assert.equal(after413.maxBytes, 4 * MIB);
  assert.equal(after413.keepBytes, learnedKeepBytes(4 * MIB));
  assert.equal(after413.keepBytes, 3 * MIB);
  assert.notEqual(after413.allowDropAll, true, "multi-image 413 keeps the newest image");
  assert.equal(
    store.limitsFor("chat-2", route).maxBytes,
    4 * MIB,
    "payload byte cap is a route-level property",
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
  assert.equal(afterClear.maxBytes, 4 * MIB, "route byte cap survives session compaction");
});

test("a single-image 413 enables dropping only an oversized last image, and restoreRouteBytes clears it", () => {
  const store = new MediaLimitStore();
  const route = mediaRouteForModel({ provider: "openai", id: "gpt-4o", baseUrl: "https://c.test" });
  store.recordRejection(
    "chat-1",
    route,
    { kind: "image-count", maxImages: 4 },
    { imageCount: 6, totalBytes: 6 * MIB },
  );
  const after413 = store.recordRejection(
    "chat-1",
    route,
    { kind: "payload-too-large" },
    { imageCount: 1, totalBytes: 4 * MIB },
  );
  assert.equal(after413.maxBytes, 2 * MIB);
  assert.equal(after413.allowDropAll, true);
  store.restoreRouteBytes(route);
  const restored = store.limitsFor("chat-1", route);
  assert.equal(restored.maxBytes, SCREENSHOT_TRIM_LIMITS.maxBytes);
  assert.notEqual(restored.allowDropAll, true);
  assert.equal(restored.maxImages, 4, "restoring bytes keeps the learned count cap");
});

test("learned payload cap keeps the newest image when it alone fits, and count-only caps never drop the newest", () => {
  const store = new MediaLimitStore();
  const route = mediaRouteForModel({ provider: "openai", id: "gpt-4o", baseUrl: "https://d.test" });

  // Two 5 MiB images sent against a 413 derive a 5 MiB route cap (keepBytes 3.75 MiB).
  const learned = store.recordRejection(
    "chat-1",
    route,
    { kind: "payload-too-large" },
    { imageCount: 2, totalBytes: 10 * MIB },
  );
  assert.equal(learned.maxBytes, 5 * MIB);
  assert.notEqual(learned.allowDropAll, true);
  const five = `x`.repeat(5 * MIB);
  const twoImages = [imageMessage(five), imageMessage("y".repeat(5 * MIB))];
  const kept = trimScreenshots(twoImages, undefined, learned);
  assert.deepEqual(
    carried(kept),
    ["y".repeat(5 * MIB)],
    "the newest image stays when it fits the learned cap",
  );

  // Count-only learn keeps byte behavior; two 8.5 MiB attachments keep the newest.
  const countStore = new MediaLimitStore();
  const countOnly = countStore.recordRejection(
    "chat-1",
    route,
    { kind: "image-count" },
    { imageCount: 9, totalBytes: 9 * MIB },
  );
  assert.notEqual(countOnly.allowDropAll, true);
  const big = `b${"x".repeat(Math.floor(8.5 * MIB) - 1)}`;
  const largePair = [imageMessage(`old-${big}`), imageMessage(`new-${big}`)];
  const trimmed = trimScreenshots(largePair, undefined, countOnly);
  assert.deepEqual(carried(trimmed), [`new-${big}`], "the newest large attachment stays");
  assert.equal(measureInlineMedia(trimmed).imageCount, 1);
});

test("learned route caps persist across restart with the DataStore adapter", async () => {
  const root = await mkdtemp(path.join(tmpdir(), "aiden-media-limit-"));
  try {
    const route = mediaRouteForModel({
      provider: "anthropic",
      id: "claude-sonnet",
      baseUrl: "https://api.anthropic.com",
    });
    const first = new MediaLimitStore();
    await first.attachPersistence(createMediaLimitPersistence({ root: () => root }));
    first.recordRejection(
      "chat-1",
      route,
      { kind: "image-count", maxImages: 4 },
      { imageCount: 6, totalBytes: 6 * MIB },
    );
    first.recordRejection(
      "chat-1",
      route,
      { kind: "payload-too-large" },
      { imageCount: 1, totalBytes: 4 * MIB },
    );
    await first.flush();

    const second = new MediaLimitStore();
    await second.attachPersistence(createMediaLimitPersistence({ root: () => root }));
    const restored = second.limitsFor("different-chat", route);
    assert.equal(restored.maxImages, 4);
    assert.equal(restored.maxBytes, 2 * MIB);
    assert.equal(restored.allowDropAll, true);

    // Corrupt persisted bounds (zero count, zero bytes) are ignored on load.
    const bad = new MediaLimitStore();
    await bad.attachPersistence({
      load: async () => [
        {
          provider: "anthropic",
          model: "claude-sonnet",
          baseUrl: "https://api.anthropic.com",
          maxImages: 0,
          updatedAt: 1,
        },
        {
          provider: "other",
          model: "m",
          baseUrl: "https://other.test",
          maxBytes: 0,
          updatedAt: 1,
        },
      ],
      save: async () => undefined,
    });
    assert.deepEqual(bad.limitsFor("chat", route), SCREENSHOT_TRIM_LIMITS);
    assert.deepEqual(
      bad.limitsFor(
        "chat",
        mediaRouteForModel({ provider: "other", id: "m", baseUrl: "https://other.test" }),
      ),
      SCREENSHOT_TRIM_LIMITS,
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
