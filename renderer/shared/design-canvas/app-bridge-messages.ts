// The messages a live app frame's bridge sends the canvas (design mode v2
// Phase 3a, D12, S11), read defensively. The bridge runs in the app's own
// page, which runs first and can replace any global, so every field is checked
// and bounded and anything unknown or oversized is dropped. See
// `app-bridge-source.ts` in main for the other side.

import { isAppSourcePath } from "./app-frame.js";
import { parseDesignBridgeMessage } from "./bridge-messages.js";
import type { DesignPageElement, DesignLocateResult } from "./comments.js";
import {
  parseInspectReply,
  parseInspectSource,
  type DesignInspectSource,
  type InspectCommand,
  type InspectReply,
} from "./inspect-values.js";
import {
  parseAppTokensReply,
  parseScanReply,
  type AppScanReply,
  type AppTokensReply,
} from "./app-scan-messages.js";
import { pageText } from "./page-text.js";
import { DESIGN_TEXT_EDIT_LIMITS, type DesignTextChange } from "./text-edit.js";

export { isAppSourcePath };

export const APP_BRIDGE_LIMITS = {
  route: 2048,
  message: 500,
  component: 120,
  owners: 8,
  path: 512,
  line: 10_000_000,
  requestId: 128,
} as const;

/**
 * A page's breakpoints (Phase 3c, S91): up to `count` whole widths in CSS px,
 * from `min` to `max`, strictly ascending. The bridge keeps 200–4000 before
 * posting; the wider range here only bounds what a page can claim.
 */
export const APP_BREAKPOINT_LIMITS = { min: 1, max: 8000, count: 24 } as const;

export type AppBridgeErrorKind = "error" | "rejection" | "overlay" | "module";
/** Where an error came from; `line` only when the module's source map mapped it (Phase 4b, S157). */
export type AppBridgeSourceAt = { path: string; line?: number };

export type AppBridgeMessage =
  | { type: "ready" }
  | { type: "route"; path: string }
  | { type: "error"; kind: AppBridgeErrorKind; message: string; at?: AppBridgeSourceAt }
  | { type: "hmr" }
  | { type: "escape" }
  | { type: "breakpoints"; widths: number[] }
  | {
      type: "source";
      requestId: string;
      component?: string;
      owners: string[];
      path?: string;
      line?: number;
      base?: "workspace";
    }
  /** Document scroll, once per animation frame and once right after `ready` (Phase 4a, S142). */
  | { type: "scroll"; x: number; y: number }
  /**
   * The picked element, with no page-reported `sourcePath` (S142), and the
   * source walk on that element (S125): only main's resolution of it reaches
   * an anchor.
   */
  | {
      type: "picked";
      requestId: string;
      element: Omit<DesignPageElement, "sourcePath"> | null;
      point: [number, number];
      source?: DesignInspectSource;
    }
  /** Located anchors, with no `sourcePath` on `byId` or any candidate (S142). */
  | { type: "anchors"; requestId: string; results: Record<string, DesignLocateResult> }
  /** The answer to `expect-update` (Phase 4b, S153): did the page change and settle. */
  | { type: "settled"; requestId: string; changed: boolean }
  /** A text edit the canvas asked for with `edit-begin`, echoing its id (Phase 4b, S173). */
  | { type: "edit-start"; requestId: string; element: Omit<DesignPageElement, "sourcePath"> }
  | {
      type: "edit-end";
      requestId: string;
      cancelled: boolean;
      /** Only words changed, each changed text node listed in `changes`. */
      plain: boolean;
      changes: DesignTextChange[];
      /** Not plain: the element's new text. */
      text?: string;
      element: Omit<DesignPageElement, "sourcePath"> | null;
    }
  /** Phase 5a (S217): the root's CSS variables, the answer to `tokens-read`. */
  | AppTokensReply
  /** Phase 5a (S223): the visible-element scan, the answer to `scan`. */
  | AppScanReply
  | InspectReply;

/** A message to an app frame's bridge. */
export type AppBridgeCommand =
  | { type: "set-scheme"; dark: boolean }
  | { type: "source-at"; requestId: string; x: number; y: number }
  | { type: "hover-at"; x: number; y: number; wide?: boolean }
  | { type: "hover-at"; clear: true }
  | { type: "pick-at"; requestId: string; x: number; y: number; wide?: boolean }
  | {
      type: "locate";
      requestId: string;
      items: { commentId: string; selector: string; text: string; tag: string }[];
    }
  | { type: "highlight"; commentId: string; selector?: string }
  | { type: "highlight"; clear: true }
  /** Phase 4b (S153): answer `settled` once the page changed and went quiet, or at 5 s. */
  | { type: "expect-update"; requestId: string; sinceMs: number }
  /** Phase 4b (S171): edit the inspected element's words. */
  | { type: "edit-begin"; requestId: string }
  | { type: "edit-finish"; cancel: boolean }
  /** Phase 5a (S217): answer `tokens` with the root's CSS variables. */
  | { type: "tokens-read"; requestId: string }
  /** Phase 5a (S223): answer `scanned` with the visible elements' values. */
  | { type: "scan"; requestId: string }
  | InspectCommand;

const PREFIX = "aiden-app:";
const ERROR_KINDS = new Set<string>(["error", "rejection", "overlay", "module"]);
/** The origins an app frame can have: plain http on a loopback host, with a port. */
const APP_ORIGIN = /^http:\/\/(?:127\.0\.0\.1|localhost|\[::1\]):\d{1,5}$/u;

function record(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function bounded(value: unknown, max: number): string | null {
  return typeof value === "string" && value.length > 0 && value.length <= max ? value : null;
}

function lineNumber(value: unknown): number | null {
  return typeof value === "number" &&
    Number.isInteger(value) &&
    value > 0 &&
    value <= APP_BRIDGE_LIMITS.line
    ? value
    : null;
}

function sourceAt(value: unknown): AppBridgeSourceAt | null {
  const raw = record(value);
  if (!raw || !isAppSourcePath(raw.path)) return null;
  // A line means nothing without its file; a bad line leaves the file (S157).
  const line = lineNumber(raw.line);
  return line === null ? { path: raw.path } : { path: raw.path, line };
}

/** An edit's text: raw length checked first, then one clean line (S149, S161). */
function editText(value: unknown): string | null {
  if (typeof value !== "string" || value.length > DESIGN_TEXT_EDIT_LIMITS.chars) return null;
  return pageText(value, DESIGN_TEXT_EDIT_LIMITS.chars) ?? "";
}

function editEnd(raw: Record<string, unknown>, requestId: string): AppBridgeMessage | null {
  if (
    typeof raw.cancelled !== "boolean" ||
    typeof raw.plain !== "boolean" ||
    !Array.isArray(raw.changes)
  )
    return null;
  if (raw.changes.length > DESIGN_TEXT_EDIT_LIMITS.changes) return null;
  const changes: DesignTextChange[] = [];
  for (const entry of raw.changes) {
    const change = record(entry);
    const before = change ? editText(change.before) : null;
    const after = change ? editText(change.after) : null;
    if (before === null || after === null) return null;
    changes.push({ before, after });
  }
  let element: Omit<DesignPageElement, "sourcePath"> | null = null;
  if (raw.element !== null && raw.element !== undefined) {
    const parsed = parseDesignBridgeMessage({
      type: "aiden-design:edit-start",
      element: raw.element,
    });
    element = parsed && parsed.type === "edit-start" ? withoutSourcePath(parsed.element) : null;
  }
  const message: Extract<AppBridgeMessage, { type: "edit-end" }> = {
    type: "edit-end",
    requestId,
    cancelled: raw.cancelled,
    plain: raw.plain,
    changes,
    element,
  };
  if (raw.text !== undefined) {
    const text = editText(raw.text);
    if (text === null) return null;
    message.text = text;
  }
  return message;
}

function breakpointWidths(value: unknown): number[] | null {
  if (!Array.isArray(value) || value.length > APP_BREAKPOINT_LIMITS.count) return null;
  const widths: number[] = [];
  for (const width of value) {
    if (typeof width !== "number" || !Number.isInteger(width)) return null;
    if (width < APP_BREAKPOINT_LIMITS.min || width > APP_BREAKPOINT_LIMITS.max) return null;
    if (widths.length > 0 && width <= widths[widths.length - 1]!) return null;
    widths.push(width);
  }
  return widths;
}

/**
 * Parses a message posted from an app frame. `origin` is the message event's
 * origin; anything that isn't a loopback app origin is dropped.
 */
export function parseAppBridgeMessage(data: unknown, origin: string): AppBridgeMessage | null {
  if (!APP_ORIGIN.test(origin)) return null;
  const raw = record(data);
  if (!raw || typeof raw.type !== "string" || !raw.type.startsWith(PREFIX)) return null;
  const type = raw.type.slice(PREFIX.length);
  if (type === "ready" || type === "hmr" || type === "escape") return { type };
  if (type === "route") {
    const path = bounded(raw.path, APP_BRIDGE_LIMITS.route);
    return path && path.startsWith("/") ? { type, path } : null;
  }
  if (type === "error") {
    if (typeof raw.kind !== "string" || !ERROR_KINDS.has(raw.kind)) return null;
    if (typeof raw.message !== "string" || raw.message.length > APP_BRIDGE_LIMITS.message)
      return null;
    // One clean line (4b): it shows on a card and travels in a chip and canvas_read.
    const message: AppBridgeMessage = {
      type,
      kind: raw.kind as AppBridgeErrorKind,
      message: pageText(raw.message, APP_BRIDGE_LIMITS.message) ?? "",
    };
    // A frame outside the app's own files is left out; the error still shows.
    const at = raw.at === undefined ? null : sourceAt(raw.at);
    if (at) message.at = at;
    return message;
  }
  if (type === "breakpoints") {
    const widths = breakpointWidths(raw.widths);
    return widths ? { type, widths } : null;
  }
  if (type === "source") {
    const requestId = bounded(raw.requestId, APP_BRIDGE_LIMITS.requestId);
    if (!requestId || !Array.isArray(raw.owners) || raw.owners.length > APP_BRIDGE_LIMITS.owners)
      return null;
    // The raw length checks come first and drop the whole message; then the
    // names are cleaned to one line, and a name left empty is left out (S149).
    const owners: string[] = [];
    for (const owner of raw.owners) {
      const name = bounded(owner, APP_BRIDGE_LIMITS.component);
      if (!name) return null;
      const clean = pageText(name, APP_BRIDGE_LIMITS.component);
      if (clean) owners.push(clean);
    }
    const source: Extract<AppBridgeMessage, { type: "source" }> = { type, requestId, owners };
    if (raw.component !== undefined) {
      const component = bounded(raw.component, APP_BRIDGE_LIMITS.component);
      if (!component) return null;
      const clean = pageText(component, APP_BRIDGE_LIMITS.component);
      if (clean) source.component = clean;
    }
    // A line means nothing without its file, and a bad path drops both.
    if (raw.path !== undefined && isAppSourcePath(raw.path)) {
      source.path = raw.path;
      const line = lineNumber(raw.line);
      if (line !== null) source.line = line;
      // 3d: a design app's stamp names a workspace path, not one under its root.
      if (raw.base === "workspace") source.base = "workspace";
    }
    return source;
  }
  if (type === "settled") {
    const requestId = bounded(raw.requestId, APP_BRIDGE_LIMITS.requestId);
    return requestId && typeof raw.changed === "boolean"
      ? { type, requestId, changed: raw.changed }
      : null;
  }
  if (type === "edit-start" || type === "edit-end") {
    const requestId = bounded(raw.requestId, APP_BRIDGE_LIMITS.requestId);
    if (!requestId) return null;
    if (type === "edit-end") return editEnd(raw, requestId);
    const parsed = parseDesignBridgeMessage({
      type: "aiden-design:edit-start",
      element: raw.element,
    });
    return parsed && parsed.type === "edit-start"
      ? { type, requestId, element: withoutSourcePath(parsed.element) }
      : null;
  }
  if (type === "scroll") {
    const parsed = parseDesignBridgeMessage({ ...raw, type: "aiden-design:scroll" });
    return parsed && parsed.type === "scroll" ? parsed : null;
  }
  if (type === "picked") {
    const parsed = parseDesignBridgeMessage({ ...raw, type: "aiden-design:picked" });
    if (!parsed || parsed.type !== "picked") return null;
    const picked: Extract<AppBridgeMessage, { type: "picked" }> = {
      type,
      requestId: parsed.requestId,
      element: parsed.element ? withoutSourcePath(parsed.element) : null,
      point: parsed.point,
    };
    const source = raw.source === undefined ? null : pickedSource(raw.source);
    if (source) picked.source = source;
    return picked;
  }
  if (type === "anchors") {
    const parsed = parseDesignBridgeMessage({ ...raw, type: "aiden-design:anchors" });
    if (!parsed || parsed.type !== "anchors") return null;
    const results: Record<string, DesignLocateResult> = {};
    for (const [commentId, result] of Object.entries(parsed.results)) {
      const clean: DesignLocateResult = {
        candidates: result.candidates.map((candidate) => withoutSourcePath(candidate)),
      };
      if (result.byId) clean.byId = withoutSourcePath(result.byId);
      results[commentId] = clean;
    }
    return { type, requestId: parsed.requestId, results };
  }
  if (type === "tokens") return parseAppTokensReply(raw);
  if (type === "scanned") return parseScanReply(raw);
  return parseInspectReply(type, raw);
}

/** A page element without the page's own `sourcePath`, which an app frame never carries (S142). */
function withoutSourcePath<T extends DesignPageElement>(element: T): T {
  const { sourcePath: _dropped, ...rest } = element;
  return rest as T;
}

/**
 * The source walk a `picked` carries, under the `source` message's rules
 * (S125, S149). Unlike a bad `source` message, a bad source here drops only
 * itself: the pick still anchors the comment.
 */
function pickedSource(value: unknown): DesignInspectSource | null {
  const raw = record(value);
  if (!raw || !Array.isArray(raw.owners) || raw.owners.length > APP_BRIDGE_LIMITS.owners)
    return null;
  if (raw.owners.some((owner) => !bounded(owner, APP_BRIDGE_LIMITS.component))) return null;
  if (raw.component !== undefined && !bounded(raw.component, APP_BRIDGE_LIMITS.component))
    return null;
  return parseInspectSource(raw);
}

/**
 * Posts a command to an app frame. The frame has its app's origin, so the
 * message is addressed to it: if the frame has navigated elsewhere, nothing
 * is delivered.
 */
export function postToAppPage(
  target: Window | null | undefined,
  origin: string,
  command: AppBridgeCommand,
): void {
  if (!target || !APP_ORIGIN.test(origin)) return;
  try {
    target.postMessage({ ...command, type: `${PREFIX}${command.type}` }, origin);
  } catch {
    // A frame that went away cannot be told anything.
  }
}
