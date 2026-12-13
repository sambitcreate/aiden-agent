// Adaptive media-rejection classifier and in-memory learned media bounds.
//
// Providers reject oversized multimodal requests in two common ways:
// 1. Image-count limits (sometimes naming an explicit per-request cap, e.g.
//    "at most 5 images", and sometimes only reporting "too many images").
// 2. Payload-size limits (HTTP 413 / request_too_large / payload too large).
//
// Explicit per-request count caps are a property of the provider route
// (`provider/model/baseUrl`) and are shared across sessions. Fallback halved
// count caps and halved payload byte caps are scoped to `(session, route)` and
// cleared after full compaction shrinks the session history.
//
// Learned count caps apply a 25% headroom window between trigger (`maxImages`)
// and target (`keepImages`) so subsequent turns stay prompt-cache friendly.

import type { AssistantMessage } from "@earendil-works/pi-ai";
import {
  SCREENSHOT_TRIM_LIMITS,
  type InlineMediaMeasurement,
  type ScreenshotTrimLimits,
} from "./screenshot-trimming.js";

/** Maximum reactive media-trimming retries per turn before falling through. */
export const MAX_MEDIA_RECOVERY_RETRIES = 3;

export type MediaRejection =
  | { readonly kind: "image-count"; readonly maxImages?: number }
  | { readonly kind: "payload-too-large" };

export interface MediaRouteKey {
  readonly provider: string;
  readonly model: string;
  readonly baseUrl?: string;
}

const NON_MEDIA_ERROR_PATTERNS: readonly RegExp[] = [
  /\brate limit\b/iu,
  /\btoo many requests\b/iu,
  /^(?:[\w -]+ API error \(429\):|429(?:\s|:|$))/iu,
];

const IMAGE_NOUN = "(?:images?|image\\s+blocks?|visual\\s+inputs?|pictures?|media\\s+items?)";

/** Inclusive numeric image-cap patterns: captured group 1 is the maximum allowed count. */
const INCLUSIVE_IMAGE_CAP_PATTERNS: readonly RegExp[] = [
  new RegExp(`\\bat\\s+most\\s+(\\d+)\\s+${IMAGE_NOUN}\\b`, "iu"),
  new RegExp(`\\b(?:maximum|max)(?:imum)?\\s+(?:of\\s+)?(\\d+)\\s+${IMAGE_NOUN}\\b`, "iu"),
  new RegExp(
    `\\b(?:exceed(?:s|ed)?|over|more\\s+than)\\s+(?:the\\s+)?(?:maximum|max)(?:\\s+allowed)?\\s+(?:number\\s+of\\s+)?${IMAGE_NOUN}(?:\\s*(?:of|:|is|=|\\())?\\s*(\\d+)\\b`,
    "iu",
  ),
  new RegExp(`\\b(?:limit|cap)\\s+(?:of|is|:)\\s*(\\d+)\\s+${IMAGE_NOUN}\\b`, "iu"),
  new RegExp(
    `\\b${IMAGE_NOUN}(?:\\s+(?:per\\s+request|limit|count))?\\s*(?:must\\s+be|cannot\\s+exceed|can't\\s+exceed|<=|≤|is\\s+limited\\s+to|limited\\s+to|capped\\s+at)\\s*(?:at\\s+most\\s+)?(\\d+)\\b`,
    "iu",
  ),
  new RegExp(
    `\\b(?:up\\s+to|no\\s+more\\s+than|not\\s+more\\s+than)\\s+(\\d+)\\s+${IMAGE_NOUN}\\b`,
    "iu",
  ),
  new RegExp(
    `\\b(?:supports?|allows?|accepts?)\\s+(?:up\\s+to|at\\s+most|a\\s+maximum\\s+of)\\s+(\\d+)\\s+${IMAGE_NOUN}\\b`,
    "iu",
  ),
  new RegExp(
    `\\b(?:maximum|max)\\s+(?:number\\s+of\\s+)?${IMAGE_NOUN}(?:\\s+per\\s+request)?\\s*(?:is|:|=)\\s*(\\d+)\\b`,
    "iu",
  ),
  new RegExp(
    `\\b(?:received|sent|found|got)\\s+\\d+\\s+${IMAGE_NOUN}[^\\n]{0,80}?(?:max(?:imum)?|limit|allowed)\\s*(?:is|:|=|of)?\\s*(\\d+)\\b`,
    "iu",
  ),
  new RegExp(
    `\\btoo\\s+many\\s+${IMAGE_NOUN}[^\\n]{0,80}?(?:max(?:imum)?|limit|at\\s+most|up\\s+to)\\s*(?:is|:|=|of)?\\s*(\\d+)\\b`,
    "iu",
  ),
];

/** Exclusive numeric image-cap patterns: "fewer than N images" => maxImages = N - 1. */
const EXCLUSIVE_IMAGE_CAP_PATTERNS: readonly RegExp[] = [
  new RegExp(`\\b(?:fewer|less)\\s+than\\s+(\\d+)\\s+${IMAGE_NOUN}\\b`, "iu"),
];

const GENERIC_IMAGE_COUNT_PATTERNS: readonly RegExp[] = [
  new RegExp(`\\btoo\\s+many\\s+${IMAGE_NOUN}\\b`, "iu"),
  /\b(?:image|images|image_url|image\s+blocks?)\s+(?:count|limit)\s+(?:exceeded|reached)\b/iu,
  new RegExp(
    `\\bexceed(?:s|ed)?\\s+(?:the\\s+)?(?:max(?:imum)?\\s+)?(?:number\\s+of\\s+)?${IMAGE_NOUN}\\b`,
    "iu",
  ),
  new RegExp(
    `\\bnumber\\s+of\\s+${IMAGE_NOUN}\\s+(?:exceeds?|is\\s+greater\\s+than|cannot\\s+exceed|can't\\s+exceed)\\b`,
    "iu",
  ),
];

const PAYLOAD_TOO_LARGE_PATTERNS: readonly RegExp[] = [
  /^(?:[\w -]+ API error \(413\):|413(?:\s|:|$))/iu,
  /\b(?:status(?:\s+code)?|http(?:\s+status)?|error)\s*[:(]?\s*413\b/iu,
  /\brequest_too_large\b/iu,
  /\bpayload\s+too\s+large\b/iu,
  /\brequest\s+entity\s+too\s+large\b/iu,
  /\bcontent\s+too\s+large\b/iu,
  /\brequest\s+body\s+too\s+large\b/iu,
  /\bdecoded\s+body\s+exceeds\s+\d+\s+bytes\b/iu,
  /\brequest\s+size\s+exceeds\b/iu,
  /\bmaximum\s+request\s+size\b/iu,
];

function parseNonNegativeInt(raw: string | undefined): number | undefined {
  if (!raw) return undefined;
  const value = Number.parseInt(raw, 10);
  return Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

/**
 * Classify an assistant error message as an image-count rejection (with an
 * optional explicit numeric cap) or an HTTP 413 / payload-too-large rejection.
 */
export function classifyMediaRejection(
  message: Pick<AssistantMessage, "stopReason" | "errorMessage">,
): MediaRejection | undefined {
  if (message.stopReason !== "error" || typeof message.errorMessage !== "string") {
    return undefined;
  }
  const text = message.errorMessage.trim();
  if (!text) return undefined;
  if (NON_MEDIA_ERROR_PATTERNS.some((pattern) => pattern.test(text))) {
    return undefined;
  }
  for (const pattern of INCLUSIVE_IMAGE_CAP_PATTERNS) {
    const match = pattern.exec(text);
    const maxImages = parseNonNegativeInt(match?.[1]);
    if (maxImages !== undefined) {
      return { kind: "image-count", maxImages };
    }
  }
  for (const pattern of EXCLUSIVE_IMAGE_CAP_PATTERNS) {
    const match = pattern.exec(text);
    const bound = parseNonNegativeInt(match?.[1]);
    if (bound !== undefined) {
      return { kind: "image-count", maxImages: Math.max(0, bound - 1) };
    }
  }
  if (GENERIC_IMAGE_COUNT_PATTERNS.some((pattern) => pattern.test(text))) {
    return { kind: "image-count" };
  }
  if (PAYLOAD_TOO_LARGE_PATTERNS.some((pattern) => pattern.test(text))) {
    return { kind: "payload-too-large" };
  }
  return undefined;
}

/** Build a normalized route key from a Pi model object. */
export function mediaRouteForModel(model: {
  provider: string;
  id: string;
  baseUrl?: string;
}): MediaRouteKey {
  return {
    provider: model.provider,
    model: model.id,
    ...(typeof model.baseUrl === "string" && model.baseUrl ? { baseUrl: model.baseUrl } : {}),
  };
}

function normalizeRouteKey(route: MediaRouteKey): string {
  const baseUrl = (route.baseUrl ?? "").trim().replace(/\/+$/u, "");
  return `${route.provider}\0${route.model}\0${baseUrl}`;
}

function sessionRouteKey(sessionId: string, routeId: string): string {
  return `${sessionId}\0${routeId}`;
}

/**
 * 25% headroom window between trigger (`maxImages`) and target (`keepImages`)
 * for learned count caps, so subsequent turns append without cutting on every
 * turn.
 */
export function learnedKeepImages(maxImages: number): number {
  if (maxImages <= 0) return 0;
  return Math.max(1, Math.floor(maxImages * 0.75));
}

/** 25% headroom window for learned payload byte triggers. */
export function learnedKeepBytes(maxBytes: number): number {
  if (maxBytes <= 0) return 0;
  return Math.floor(maxBytes * 0.75);
}

interface SessionRouteBound {
  maxImages?: number;
  maxBytes?: number;
}

const MAX_ROUTE_ENTRIES = 256;
const MAX_SESSION_ROUTE_ENTRIES = 512;

function touchBoundedMap<K, V>(map: Map<K, V>, key: K, value: V, maxEntries: number): void {
  if (map.has(key)) map.delete(key);
  map.set(key, value);
  while (map.size > maxEntries) {
    const oldest = map.keys().next().value;
    if (oldest === undefined) break;
    map.delete(oldest);
  }
}

/**
 * In-memory store of learned media bounds:
 * - Explicit per-request image count caps are shared by route (`provider/model/baseUrl`).
 * - Fallback halved count caps and payload byte caps are scoped to `(session, route)`.
 */
export class MediaLimitStore {
  private readonly routeMaxImages = new Map<string, number>();
  private readonly sessionBounds = new Map<string, SessionRouteBound>();

  /** Compute effective media-budget limits for `(sessionId, route)`. */
  limitsFor(
    sessionId: string,
    route: MediaRouteKey,
    baseLimits: ScreenshotTrimLimits = SCREENSHOT_TRIM_LIMITS,
  ): ScreenshotTrimLimits {
    const routeId = normalizeRouteKey(route);
    const sharedCount = this.routeMaxImages.get(routeId);
    const sessionBound = this.sessionBounds.get(sessionRouteKey(sessionId, routeId));

    const learnedCount =
      sharedCount !== undefined && sessionBound?.maxImages !== undefined
        ? Math.min(sharedCount, sessionBound.maxImages)
        : (sharedCount ?? sessionBound?.maxImages);
    const learnedBytes = sessionBound?.maxBytes;

    const tightenCount = learnedCount !== undefined && learnedCount < baseLimits.maxImages;
    const tightenBytes = learnedBytes !== undefined && learnedBytes < baseLimits.maxBytes;

    if (!tightenCount && !tightenBytes) {
      return baseLimits;
    }

    const maxImages = tightenCount ? learnedCount : baseLimits.maxImages;
    const keepImages = tightenCount
      ? Math.min(maxImages, learnedKeepImages(maxImages))
      : baseLimits.keepImages;
    const maxBytes = tightenBytes ? learnedBytes : baseLimits.maxBytes;
    const keepBytes = tightenBytes
      ? Math.min(maxBytes, learnedKeepBytes(maxBytes))
      : baseLimits.keepBytes;

    return {
      maxImages,
      maxBytes,
      keepImages,
      keepBytes,
      allowDropAll: true,
    };
  }

  /**
   * Update learned bounds after a classified media or HTTP 413 rejection.
   * Returns the tightened effective limits for `(sessionId, route)`.
   */
  recordRejection(
    sessionId: string,
    route: MediaRouteKey,
    rejection: MediaRejection,
    sent: InlineMediaMeasurement,
    baseLimits: ScreenshotTrimLimits = SCREENSHOT_TRIM_LIMITS,
  ): ScreenshotTrimLimits {
    const routeId = normalizeRouteKey(route);
    const srKey = sessionRouteKey(sessionId, routeId);
    const current = this.limitsFor(sessionId, route, baseLimits);

    if (rejection.kind === "image-count") {
      if (rejection.maxImages !== undefined) {
        const existing = this.routeMaxImages.get(routeId);
        const next =
          existing === undefined ? rejection.maxImages : Math.min(existing, rejection.maxImages);
        touchBoundedMap(this.routeMaxImages, routeId, next, MAX_ROUTE_ENTRIES);
      } else if (sent.imageCount > 0) {
        const halved = Math.floor(sent.imageCount / 2);
        const existing = this.sessionBounds.get(srKey);
        const nextMaxImages =
          existing?.maxImages === undefined ? halved : Math.min(existing.maxImages, halved);
        touchBoundedMap(
          this.sessionBounds,
          srKey,
          { ...existing, maxImages: nextMaxImages },
          MAX_SESSION_ROUTE_ENTRIES,
        );
      }
    } else if (rejection.kind === "payload-too-large" && sent.imageCount > 0) {
      const referenceBytes = Math.min(current.maxBytes, sent.totalBytes);
      const nextMaxBytes = Math.floor(referenceBytes / 2);
      const existing = this.sessionBounds.get(srKey);
      const tightenedBytes =
        existing?.maxBytes === undefined ? nextMaxBytes : Math.min(existing.maxBytes, nextMaxBytes);
      touchBoundedMap(
        this.sessionBounds,
        srKey,
        { ...existing, maxBytes: tightenedBytes },
        MAX_SESSION_ROUTE_ENTRIES,
      );
    }

    return this.limitsFor(sessionId, route, baseLimits);
  }

  /** Clear per-session learned bounds (e.g. after full compaction shrinks history). */
  clearSession(sessionId: string): void {
    const prefix = `${sessionId}\0`;
    for (const key of this.sessionBounds.keys()) {
      if (key.startsWith(prefix)) {
        this.sessionBounds.delete(key);
      }
    }
  }

  /** Clear all learned route and session bounds. */
  clearAll(): void {
    this.routeMaxImages.clear();
    this.sessionBounds.clear();
  }
}

/** Process-wide in-memory learned media limit store shared across chats. */
export const defaultMediaLimitStore = new MediaLimitStore();
