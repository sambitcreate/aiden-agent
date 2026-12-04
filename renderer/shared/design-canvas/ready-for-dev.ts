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

function stableTweaks(tweaks: DesignTweakValues | undefined): string {
  if (!tweaks) return "";
  const entries = Object.entries(tweaks).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  if (entries.length === 0) return "";
  return entries.map(([key, value]) => `${key}=${value}`).join("&");
}

/**
 * Deterministic fingerprint of the frame properties that affect its rendered
 * output. Moving or scaling a frame on the canvas does not change this value,
 * while changing route, component export, file path, viewport, design width,
 * dark/light scheme, or tweaks does.
 */
export function readyForDevFingerprint(
  frame: Pick<
    DesignFrame,
    "kind" | "appRoot" | "route" | "componentFile" | "exportName" | "path" | "viewport" | "designWidth" | "colorScheme" | "dark" | "tweaks"
  >,
): string {
  let raw: string;
  if (frame.kind === "app") {
    const vp = frame.viewport ? `${frame.viewport.width}x${frame.viewport.height}` : "";
    raw = `app|${frame.appRoot ?? "."}|${frame.route ?? "/"}|${vp}|${frame.colorScheme ?? "light"}`;
  } else if (frame.kind === "component") {
    const vp = frame.viewport ? `${frame.viewport.width}x${frame.viewport.height}` : "";
    raw = `component|${frame.appRoot ?? "."}|${frame.componentFile ?? ""}#${frame.exportName ?? ""}|${vp}|${frame.colorScheme ?? "light"}`;
  } else {
    raw = `file|${frame.path ?? ""}|${frame.designWidth ?? ""}|${frame.dark ? "dark" : "light"}|${stableTweaks(frame.tweaks)}`;
  }
  return raw.slice(0, DESIGN_READY_FOR_DEV_LIMITS.fingerprintChars);
}

function hasControlChar(value: string): boolean {
  for (let index = 0; index < value.length; index += 1) {
    if (value.charCodeAt(index) < 0x20) return true;
  }
  return false;
}

/** Parses and validates a persisted `readyForDev` payload; returns undefined if malformed. */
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
  if (rawFingerprint !== undefined && (typeof rawFingerprint !== "string" || hasControlChar(rawFingerprint))) {
    return undefined;
  }
  const fingerprint =
    typeof rawFingerprint === "string" && rawFingerprint.length > 0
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
    "kind" | "appRoot" | "route" | "componentFile" | "exportName" | "path" | "viewport" | "designWidth" | "colorScheme" | "dark" | "tweaks"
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

/** Human-readable explanation of why a Ready for Dev frame needs re-review. */
export function readyForDevStaleSummary(reasons: readonly ReadyForDevStaleReason[], openComments = 0): string {
  const parts: string[] = [];
  if (reasons.includes("code-saved")) parts.push("code updated since approval");
  if (reasons.includes("config-changed")) parts.push("frame settings changed");
  if (reasons.includes("open-comments")) {
    parts.push(openComments > 0 ? `${openComments} unresolved ${openComments === 1 ? "comment" : "comments"}` : "unresolved comments");
  }
  return parts.join(", ");
}
