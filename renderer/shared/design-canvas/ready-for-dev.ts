// Ready for Dev frame status (design mode H7): marks an app, component card,
// or file frame as approved for engineering handoff, tracks who marked it and
// when, and detects staleness when the frame's configuration changes, its code
// is saved/reloaded afterwards, or unresolved comments exist on it.

import { isRecord } from "../../../main/shared/guards.js";
import type { DesignFrame, DesignFrameKind } from "./schema.js";
import type { DesignTweakValues } from "./tweaks.js";

export const DESIGN_READY_FOR_DEV_LIMITS = {
  markedAtChars: 64,
  fingerprintChars: 512,
} as const;

export type DesignReadyForDev = {
  /** ISO-8601 timestamp when the frame was marked ready for dev. */
  markedAt: string;
  /** Who marked the frame ready for dev. */
  markedBy: "person" | "aiden";
  /** Deterministic fingerprint of the frame's approved route/file, viewport/width, look, and tweaks. */
  fingerprint?: string;
};

export type ReadyForDevStaleReason = "config-changed" | "code-saved" | "open-comments";

export type ReadyForDevStatus =
  | { state: "none" }
  | {
      state: "ready" | "stale";
      markedAt: string;
      markedBy: "person" | "aiden";
      reasons: ReadyForDevStaleReason[];
    };

/** Frame kinds that can carry a Ready for Dev approval state. */
export function canMarkReadyForDev(kind: DesignFrameKind): boolean {
  return kind === "app" || kind === "component" || kind === "file";
}

function stableTweaks(
  tweaks: DesignTweakValues | undefined,
): Array<[string, string | number | boolean]> {
  if (!tweaks) return [];
  return Object.entries(tweaks).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
}

const FNV1A_128_OFFSET = 0x6c62272e07bb014262b821756295c58dn;
const FNV1A_128_PRIME = 0x0000000001000000000000000000013bn;
const FNV1A_128_MASK = (1n << 128n) - 1n;
const UTF8_ENCODER = new TextEncoder();

/** Deterministic 128-bit FNV-1a hex digest over the full UTF-8 input (works identically in main & renderer). */
function fnv1a128Hex(input: string): string {
  const bytes = UTF8_ENCODER.encode(input);
  let hash = FNV1A_128_OFFSET;
  for (let index = 0; index < bytes.length; index += 1) {
    hash ^= BigInt(bytes[index]!);
    hash = (hash * FNV1A_128_PRIME) & FNV1A_128_MASK;
  }
  return hash.toString(16).padStart(32, "0");
}

/**
 * Deterministic fixed-length fingerprint of the frame properties that affect
 * its rendered output. Moving or scaling a frame on the canvas does not change
 * this value, while changing route, component export, file path, viewport,
 * design width, dark/light scheme, or any tweak (regardless of length or
 * embedded newlines/tabs) does.
 */
export function readyForDevFingerprint(
  frame: Pick<
    DesignFrame,
    | "kind"
    | "appRoot"
    | "route"
    | "componentFile"
    | "exportName"
    | "path"
    | "viewport"
    | "designWidth"
    | "colorScheme"
    | "dark"
    | "tweaks"
  >,
): string {
  let payload: unknown;
  if (frame.kind === "app") {
    const vp = frame.viewport ? [frame.viewport.width, frame.viewport.height] : null;
    payload = ["app", frame.appRoot ?? ".", frame.route ?? "/", vp, frame.colorScheme ?? "light"];
  } else if (frame.kind === "component") {
    const vp = frame.viewport ? [frame.viewport.width, frame.viewport.height] : null;
    payload = [
      "component",
      frame.appRoot ?? ".",
      frame.componentFile ?? "",
      frame.exportName ?? "",
      vp,
      frame.colorScheme ?? "light",
    ];
  } else {
    payload = [
      "file",
      frame.path ?? "",
      frame.designWidth ?? null,
      frame.dark ? "dark" : "light",
      stableTweaks(frame.tweaks),
    ];
  }
  return `v1:${fnv1a128Hex(JSON.stringify(payload))}`;
}

function hasControlChar(value: string): boolean {
  for (let index = 0; index < value.length; index += 1) {
    if (value.charCodeAt(index) < 0x20) return true;
  }
  return false;
}

/** Parses and validates a persisted `readyForDev` payload; drops only a malformed fingerprint while keeping valid timestamps/attribution. */
export function parseReadyForDev(value: unknown): DesignReadyForDev | undefined {
  if (!isRecord(value)) return undefined;
  const markedAt = value.markedAt;
  if (
    typeof markedAt !== "string" ||
    markedAt.length === 0 ||
    markedAt.length > DESIGN_READY_FOR_DEV_LIMITS.markedAtChars ||
    !Number.isFinite(Date.parse(markedAt))
  ) {
    return undefined;
  }
  const markedBy = value.markedBy;
  if (markedBy !== "person" && markedBy !== "aiden") return undefined;
  const rawFingerprint = value.fingerprint;
  const fingerprint =
    typeof rawFingerprint === "string" &&
    rawFingerprint.length > 0 &&
    !hasControlChar(rawFingerprint)
      ? rawFingerprint.slice(0, DESIGN_READY_FOR_DEV_LIMITS.fingerprintChars)
      : undefined;
  return {
    markedAt,
    markedBy,
    ...(fingerprint !== undefined ? { fingerprint } : {}),
  };
}

/** Creates a fresh `DesignReadyForDev` stamp for `frame` at `now`. */
export function createReadyForDev(
  frame: Pick<
    DesignFrame,
    | "kind"
    | "appRoot"
    | "route"
    | "componentFile"
    | "exportName"
    | "path"
    | "viewport"
    | "designWidth"
    | "colorScheme"
    | "dark"
    | "tweaks"
  >,
  markedBy: "person" | "aiden",
  now: Date = new Date(),
): DesignReadyForDev {
  return {
    markedAt: now.toISOString(),
    markedBy,
    fingerprint: readyForDevFingerprint(frame),
  };
}

/** Evaluates whether a frame is unmarked, cleanly ready for dev, or stale. */
export function readyForDevStatus(
  frame: Pick<
    DesignFrame,
    | "kind"
    | "appRoot"
    | "route"
    | "componentFile"
    | "exportName"
    | "path"
    | "viewport"
    | "designWidth"
    | "colorScheme"
    | "dark"
    | "tweaks"
    | "readyForDev"
  >,
  context: {
    /** Wall-clock epoch ms when the frame's live page or file last changed. */
    lastSavedAtMs?: number | null;
    /** Number of unresolved (open or sent) comments anchored to this frame. */
    openComments?: number;
  } = {},
): ReadyForDevStatus {
  const ready = frame.readyForDev;
  if (!ready || !canMarkReadyForDev(frame.kind)) return { state: "none" };
  const reasons: ReadyForDevStaleReason[] = [];
  if (ready.fingerprint !== undefined && ready.fingerprint !== readyForDevFingerprint(frame)) {
    reasons.push("config-changed");
  }
  const markedAtMs = Date.parse(ready.markedAt);
  if (
    typeof context.lastSavedAtMs === "number" &&
    Number.isFinite(context.lastSavedAtMs) &&
    Number.isFinite(markedAtMs) &&
    context.lastSavedAtMs > markedAtMs
  ) {
    reasons.push("code-saved");
  }
  if (typeof context.openComments === "number" && context.openComments > 0) {
    reasons.push("open-comments");
  }
  return {
    state: reasons.length > 0 ? "stale" : "ready",
    markedAt: ready.markedAt,
    markedBy: ready.markedBy,
    reasons,
  };
}

/** Returns the latest finite epoch ms among optional per-frame and per-app save timestamps. */
export function latestSaveEpochMs(a?: number | null, b?: number | null): number | null {
  const validA = typeof a === "number" && Number.isFinite(a) && a > 0 ? a : null;
  const validB = typeof b === "number" && Number.isFinite(b) && b > 0 ? b : null;
  if (validA === null) return validB;
  if (validB === null) return validA;
  return Math.max(validA, validB);
}

/** Human-readable explanation of why a Ready for Dev frame needs re-review. */
export function readyForDevStaleSummary(
  reasons: readonly ReadyForDevStaleReason[],
  openComments = 0,
): string {
  const parts: string[] = [];
  if (reasons.includes("code-saved")) parts.push("code updated since approval");
  if (reasons.includes("config-changed")) parts.push("frame settings changed");
  if (reasons.includes("open-comments")) {
    parts.push(
      openComments > 0
        ? `${openComments} unresolved ${openComments === 1 ? "comment" : "comments"}`
        : "unresolved comments",
    );
  }
  return parts.join(", ");
}
