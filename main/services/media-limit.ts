// Adaptive media-rejection classifier and learned media bounds.
//
// Providers reject oversized multimodal requests in two common ways:
// 1. Image-count limits (sometimes naming an explicit per-request cap, e.g.
//    "at most 5 images", and sometimes only reporting "too many images").
// 2. Payload-size limits (HTTP 413 / request_too_large / payload too large).
//
// Explicit per-request count caps and payload byte caps are properties of the
// provider route (`provider/model/baseUrl`) and are shared across sessions.
// Explicit caps are validated against the actually sent image count, reject
// zero, and can be re-learned (including ratcheting down on repeated
// rejections). Fallback halved count caps are scoped to `(session, route)`.
// Route bounds persist across restarts when a persistence adapter is attached.
//
// Learned count caps apply a 25% headroom window between trigger (`maxImages`)
// and target (`keepImages`) so subsequent turns stay prompt-cache friendly.
// Learned byte caps apply the same window; dropping the last image is allowed
// only when a payload 413 proved that even a single image does not fit.

import type { AssistantMessage } from "@earendil-works/pi-ai";
import {
  SCREENSHOT_TRIM_LIMITS,
  type InlineMediaMeasurement,
  type ScreenshotTrimLimits,
} from "./screenshot-trimming.js";

/** Maximum reactive media-trimming retries per turn before falling through. */
export const MAX_MEDIA_RECOVERY_RETRIES = 3;

export type MediaRejection =
  | {
      readonly kind: "image-count";
      readonly maxImages?: number;
      /** "message" for per-message caps, which are not request totals. */
      readonly scope?: "request" | "message";
    }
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

/** Context/token overflows belong to compaction, never to image trimming. */
const CONTEXT_OVERFLOW_PATTERNS: readonly RegExp[] = [
  /\bprompt (?:is )?too long\b/iu,
  /\bprompt exceeds max length\b/iu,
  /\bexceeds (?:the )?context window\b/iu,
  /\bexceeds (?:the )?(?:model'?s )?maximum context length\b/iu,
  /\binput token count.*exceeds\b/iu,
  /\bmaximum prompt length is \d+\b/iu,
  /\breduce the length of the messages\b/iu,
  /\bmaximum context length is \d+ tokens\b/iu,
  /\bexceeds (?:the )?maximum allowed input length\b/iu,
  /\bexceeds the available context size\b/iu,
  /\bgreater than the context length\b/iu,
  /\bcontext window exceeds limit\b/iu,
  /\bexceeded model token limit\b/iu,
  /\btoo large for model with \d+ maximum context length\b/iu,
  /\bmodel_context_window_exceeded\b/iu,
  /\bcontext[_ ]length[_ ]exceeded\b/iu,
  /\btoo many (?:input )?tokens\b/iu,
  /\btoken limit exceeded\b/iu,
  /\bprompt has [\d,]+ tokens?\b/iu,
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

const PER_MESSAGE_SCOPE_PATTERN = /\bper\s+(?:message|each\s+message|user\s+message)\b/iu;

function parsePositiveInt(raw: string | undefined): number | undefined {
  if (!raw) return undefined;
  const value = Number.parseInt(raw, 10);
  return Number.isSafeInteger(value) && value >= 1 ? value : undefined;
}

function isPositiveSafeInt(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 1;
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
  if (CONTEXT_OVERFLOW_PATTERNS.some((pattern) => pattern.test(text))) {
    return undefined;
  }
  const scope = PER_MESSAGE_SCOPE_PATTERN.test(text) ? "message" : "request";
  let sawNumericCap = false;
  for (const pattern of INCLUSIVE_IMAGE_CAP_PATTERNS) {
    const match = pattern.exec(text);
    if (!match?.[1]) continue;
    sawNumericCap = true;
    const maxImages = parsePositiveInt(match[1]);
    if (maxImages !== undefined) {
      return {
        kind: "image-count",
        maxImages,
        ...(scope === "message" ? { scope: "message" as const } : {}),
      };
    }
  }
  for (const pattern of EXCLUSIVE_IMAGE_CAP_PATTERNS) {
    const match = pattern.exec(text);
    if (!match?.[1]) continue;
    sawNumericCap = true;
    const bound = parsePositiveInt(match[1]);
    if (bound !== undefined && bound > 1) {
      return {
        kind: "image-count",
        maxImages: bound - 1,
        ...(scope === "message" ? { scope: "message" as const } : {}),
      };
    }
  }
  // A numeric cap that parsed to zero (for example "at most 0 images") is not
  // trusted as a permanent bound; treat the rejection as a generic count cap.
  if (sawNumericCap) {
    return { kind: "image-count", ...(scope === "message" ? { scope: "message" as const } : {}) };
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

export interface RouteMediaBound {
  readonly route: MediaRouteKey;
  readonly maxImages?: number;
  readonly maxBytes?: number;
  readonly allowDropAllBytes?: boolean;
  readonly updatedAt: number;
}

export interface SessionMediaBound {
  readonly maxImages?: number;
}

export interface MediaLimitStoreSnapshot {
  readonly routeBounds: ReadonlyMap<string, RouteMediaBound>;
  readonly sessionBounds: ReadonlyMap<string, SessionMediaBound>;
}

/** Persisted form of one route's learned media bounds. */
export interface PersistedMediaRouteBound {
  readonly provider: string;
  readonly model: string;
  readonly baseUrl?: string;
  readonly maxImages?: number;
  readonly maxBytes?: number;
  readonly allowDropAllBytes?: boolean;
  readonly updatedAt: number;
}

/** Storage adapter for learned route bounds (implemented over DataStore in main). */
export interface MediaLimitPersistence {
  load(): Promise<readonly PersistedMediaRouteBound[]>;
  save(routes: readonly PersistedMediaRouteBound[]): Promise<void>;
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
 * Store of learned media bounds:
 * - Explicit per-request image count caps and payload byte caps are shared by
 *   route (`provider/model/baseUrl`) and optionally persisted across launches.
 * - Fallback halved count caps are scoped to `(session, route)`.
 */
export class MediaLimitStore {
  private readonly routeBounds = new Map<string, RouteMediaBound>();
  private readonly sessionBounds = new Map<string, SessionMediaBound>();
  private persistence: MediaLimitPersistence | undefined;
  private persistChain: Promise<void> = Promise.resolve();
  private readonly now: () => number;

  constructor(options: { now?: () => number } = {}) {
    this.now = options.now ?? Date.now;
  }

  /** Attach persistence and hydrate any saved route bounds. */
  async attachPersistence(persistence: MediaLimitPersistence): Promise<void> {
    this.persistence = persistence;
    await this.loadPersisted();
  }

  /** Read persisted route bounds without replacing newer in-memory bounds. */
  async loadPersisted(): Promise<void> {
    if (!this.persistence) return;
    let rows: readonly PersistedMediaRouteBound[];
    try {
      rows = await this.persistence.load();
    } catch {
      return;
    }
    for (const row of rows) {
      if (typeof row.provider !== "string" || typeof row.model !== "string") continue;
      const maxImages = isPositiveSafeInt(row.maxImages) ? row.maxImages : undefined;
      const maxBytes = isPositiveSafeInt(row.maxBytes) ? row.maxBytes : undefined;
      if (maxImages === undefined && maxBytes === undefined) continue;
      if (row.baseUrl !== undefined && typeof row.baseUrl !== "string") continue;
      const updatedAt =
        typeof row.updatedAt === "number" && Number.isFinite(row.updatedAt) ? row.updatedAt : 0;
      const route: MediaRouteKey = {
        provider: row.provider,
        model: row.model,
        ...(row.baseUrl ? { baseUrl: row.baseUrl } : {}),
      };
      const routeId = normalizeRouteKey(route);
      const local = this.routeBounds.get(routeId);
      if (local && local.updatedAt >= updatedAt) continue;
      touchBoundedMap(
        this.routeBounds,
        routeId,
        {
          route,
          ...(maxImages === undefined ? {} : { maxImages }),
          ...(maxBytes === undefined ? {} : { maxBytes }),
          ...(row.allowDropAllBytes === true ? { allowDropAllBytes: true } : {}),
          updatedAt,
        },
        MAX_ROUTE_ENTRIES,
      );
    }
  }

  /** Wait until every scheduled persistence write has finished. */
  async flush(): Promise<void> {
    await this.persistChain;
  }

  private schedulePersist(): void {
    if (!this.persistence) return;
    const persistence = this.persistence;
    this.persistChain = this.persistChain
      .then(async () => {
        const rows: PersistedMediaRouteBound[] = [...this.routeBounds.values()].map((bound) => ({
          provider: bound.route.provider,
          model: bound.route.model,
          ...(bound.route.baseUrl ? { baseUrl: bound.route.baseUrl } : {}),
          ...(bound.maxImages === undefined ? {} : { maxImages: bound.maxImages }),
          ...(bound.maxBytes === undefined ? {} : { maxBytes: bound.maxBytes }),
          ...(bound.allowDropAllBytes ? { allowDropAllBytes: true } : {}),
          updatedAt: bound.updatedAt,
        }));
        await persistence.save(rows);
      })
      .catch(() => undefined);
  }

  /** Compute effective media-budget limits for `(sessionId, route)`. */
  limitsFor(
    sessionId: string,
    route: MediaRouteKey,
    baseLimits: ScreenshotTrimLimits = SCREENSHOT_TRIM_LIMITS,
  ): ScreenshotTrimLimits {
    const routeId = normalizeRouteKey(route);
    const routeBound = this.routeBounds.get(routeId);
    const sessionBound = this.sessionBounds.get(sessionRouteKey(sessionId, routeId));

    const countCaps = [routeBound?.maxImages, sessionBound?.maxImages].filter(isPositiveSafeInt);
    const learnedCount = countCaps.length > 0 ? Math.min(...countCaps) : undefined;
    const learnedBytes = routeBound?.maxBytes;

    const tightenCount = learnedCount !== undefined && learnedCount < baseLimits.maxImages;
    const tightenBytes = learnedBytes !== undefined && learnedBytes < baseLimits.maxBytes;

    if (!tightenCount && !tightenBytes) {
      return baseLimits;
    }

    const maxImages = tightenCount ? learnedCount : baseLimits.maxImages;
    const keepImages = tightenCount
      ? Math.min(maxImages, learnedKeepImages(maxImages))
      : baseLimits.keepImages;
    const maxBytes = tightenBytes
      ? Math.min(baseLimits.maxBytes, learnedBytes)
      : baseLimits.maxBytes;
    const keepBytes = tightenBytes
      ? Math.min(maxBytes, learnedKeepBytes(maxBytes))
      : baseLimits.keepBytes;
    const allowDropAll = tightenBytes && routeBound?.allowDropAllBytes === true;

    return {
      maxImages,
      maxBytes,
      keepImages,
      keepBytes,
      ...(allowDropAll ? { allowDropAll: true } : {}),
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
      const explicit =
        rejection.scope !== "message" &&
        isPositiveSafeInt(rejection.maxImages) &&
        sent.imageCount > rejection.maxImages
          ? rejection.maxImages
          : undefined;
      if (explicit !== undefined) {
        const existing = this.routeBounds.get(routeId);
        const existingMax = existing?.maxImages;
        // A repeated identical cap means the learned trigger still let a
        // rejected request through; ratchet it down so recovery can progress.
        const nextMax =
          existingMax !== undefined && existingMax === explicit
            ? Math.max(1, existingMax - 1)
            : explicit;
        if (nextMax !== existingMax) {
          touchBoundedMap(
            this.routeBounds,
            routeId,
            {
              ...existing,
              route,
              maxImages: nextMax,
              updatedAt: this.now(),
            },
            MAX_ROUTE_ENTRIES,
          );
          this.schedulePersist();
        }
      } else if (sent.imageCount > 1) {
        const halved = Math.max(1, Math.floor(sent.imageCount / 2));
        const existing = this.sessionBounds.get(srKey);
        const existingMax = existing?.maxImages;
        let nextMax = existingMax === undefined ? halved : Math.min(existingMax, halved);
        if (existingMax !== undefined && nextMax === existingMax && existingMax > 1) {
          nextMax = existingMax - 1;
        }
        if (existingMax === undefined || nextMax < existingMax) {
          touchBoundedMap(
            this.sessionBounds,
            srKey,
            { ...existing, maxImages: nextMax },
            MAX_SESSION_ROUTE_ENTRIES,
          );
        }
      }
    } else if (rejection.kind === "payload-too-large" && sent.imageCount > 0) {
      const existing = this.routeBounds.get(routeId);
      const existingBytes = existing?.maxBytes;
      const referenceBytes = Math.min(current.maxBytes, Math.max(1, sent.totalBytes));
      const halved = Math.max(1, Math.floor(referenceBytes / 2));
      let nextMaxBytes = existingBytes === undefined ? halved : Math.min(existingBytes, halved);
      if (existingBytes !== undefined && nextMaxBytes === existingBytes && existingBytes > 1) {
        nextMaxBytes = Math.max(1, Math.floor(existingBytes * 0.75));
      }
      if (nextMaxBytes !== existingBytes) {
        // A 413 on a request with one image proves that image must be dropped
        // when it alone exceeds the learned cap.
        const allowDropAllBytes = existing?.allowDropAllBytes === true || sent.imageCount <= 1;
        touchBoundedMap(
          this.routeBounds,
          routeId,
          {
            ...existing,
            route,
            maxBytes: nextMaxBytes,
            ...(allowDropAllBytes ? { allowDropAllBytes: true } : {}),
            updatedAt: this.now(),
          },
          MAX_ROUTE_ENTRIES,
        );
        this.schedulePersist();
      }
    }

    return this.limitsFor(sessionId, route, baseLimits);
  }

  /** Restore a route's payload byte bound after a retry without images still failed. */
  restoreRouteBytes(route: MediaRouteKey): void {
    const routeId = normalizeRouteKey(route);
    const existing = this.routeBounds.get(routeId);
    if (!existing || (existing.maxBytes === undefined && !existing.allowDropAllBytes)) return;
    const { maxBytes: _maxBytes, allowDropAllBytes: _allowDropAllBytes, ...rest } = existing;
    if (rest.maxImages === undefined) {
      this.routeBounds.delete(routeId);
    } else {
      this.routeBounds.set(routeId, { ...rest, updatedAt: this.now() });
    }
    this.schedulePersist();
  }

  /** Capture the in-memory state so a rejected candidate can be rolled back. */
  snapshot(): MediaLimitStoreSnapshot {
    return {
      routeBounds: new Map(
        [...this.routeBounds.entries()].map(([key, value]) => [key, { ...value }]),
      ),
      sessionBounds: new Map(
        [...this.sessionBounds.entries()].map(([key, value]) => [key, { ...value }]),
      ),
    };
  }

  /** Roll back to a snapshot taken before a tentative rejection update. */
  restore(snapshot: MediaLimitStoreSnapshot): void {
    this.routeBounds.clear();
    for (const [key, value] of snapshot.routeBounds) this.routeBounds.set(key, { ...value });
    this.sessionBounds.clear();
    for (const [key, value] of snapshot.sessionBounds) {
      this.sessionBounds.set(key, { ...value });
    }
    this.schedulePersist();
  }

  /** Clear per-session fallback bounds. Route bounds are shared and stay. */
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
    this.routeBounds.clear();
    this.sessionBounds.clear();
    this.schedulePersist();
  }
}

/** Process-wide learned media limit store shared across chats. */
export const defaultMediaLimitStore = new MediaLimitStore();
