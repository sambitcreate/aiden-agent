// The inspector's contract (design mode v2 Phase 4a, S119, S121, S149): what
// the in-page inspect core reports, and the one parser that turns it into
// numbers, keywords and hex colours. The page runs first and can replace any
// global (S11), so the core's strings are only a convenience; this parser is
// the boundary every user (the popover, chips and `design_inspect`) goes
// through. A value that doesn't parse is null, shown as "—", never quoted.

import { isAppSourcePath } from "./app-frame.js";
import { pageText } from "./page-text.js";
import type { DesignRect } from "./schema.js";

export const INSPECT_LIMITS = {
  value: 64,
  family: 80,
  text: 80,
  crumbs: 6,
  crumb: 60,
  selector: 300,
  elements: 5,
  component: 120,
  owners: 8,
  tag: 64,
  line: 10_000_000,
  coord: 10_000_000,
  requestId: 128,
} as const;

/** What the inspect core reports, before any checking: every value a string. */
export type InspectRaw = Record<string, unknown>;
export type InspectPx = number | null;
export type DesignInspectValues = {
  size: { width: number; height: number };
  font: {
    family: string | null;
    size: InspectPx;
    weight: number | null;
    lineHeight: InspectPx | "normal";
    tracking: InspectPx | "normal";
  };
  box: {
    padding: [InspectPx, InspectPx, InspectPx, InspectPx];
    display: string | null;
    gap: { row: InspectPx | "normal"; column: InspectPx | "normal" };
    align: string | null;
    justify: string | null;
  };
  /** Top-left, top-right, bottom-right, bottom-left. */
  radius: [InspectPx, InspectPx, InspectPx, InspectPx];
  /** `#rrggbb`, or `#rrggbbaa` below full alpha. */
  color: string | null;
  background: string | null;
  /** Set for a colour in a space the parser doesn't convert (lab, display-p3): shown as "Other colour space". */
  otherSpace?: { color?: true; background?: true };
};
export type DesignInspectSource = {
  component?: string;
  owners: string[];
  path?: string;
  line?: number;
  base?: "workspace";
};
export type DesignInspectedElement = {
  selector: string;
  tag: string;
  text: string;
  /** Document CSS px, scroll included (S142). */
  rect: DesignRect;
  parentRect?: DesignRect;
  /** Phase 4c (S196): the parent's name, present with `parentRect` (absent only for body, or a page loaded before 4c). */
  parent?: DesignElementBrief;
  crumbs: string[];
  values: DesignInspectValues;
  source?: DesignInspectSource;
  /** Which steps can go anywhere from this element; a missing one reads as false (S122, S146). */
  steps?: Record<InspectStep, boolean>;
  /** Phase 4b (S163, S189): only an app frame's bridge reports it, for an element Edit text can edit. */
  editable?: true;
  /**
   * Phase 5a (S256): one of its direct child nodes is non-blank text. Only then
   * are its colour, font size and line height judged; false when a page left it out.
   */
  ownText: boolean;
};

/** An element's name as a page reported it: enough to find it again (4c, S196). */
export type DesignElementBrief = { selector: string; tag: string; text: string };

/** A command to either bridge (both prefixes take the same shapes). */
export type InspectCommand =
  | { type: "inspect-at"; requestId: string; x: number; y: number }
  | { type: "inspect-root"; requestId: string }
  | { type: "inspect-step"; requestId: string; step: InspectStep }
  | { type: "measure-at"; requestId: string; x: number; y: number }
  | { type: "inspect-clear" };
export type InspectStep = "parent" | "child" | "previous" | "next";
export type InspectReply =
  | { type: "inspected"; requestId: string; element: DesignInspectedElement | null }
  | {
      type: "measured";
      requestId: string;
      target: DesignRect | null;
      contains: boolean;
      element?: DesignElementBrief;
    };

function record(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function coord(value: unknown): number | null {
  return typeof value === "number" &&
    Number.isFinite(value) &&
    Math.abs(value) <= INSPECT_LIMITS.coord
    ? value
    : null;
}

/** A page rect: finite, bounded, with no negative side. */
export function parseInspectRect(value: unknown): DesignRect | null {
  const box = record(value);
  if (!box) return null;
  const x = coord(box.x);
  const y = coord(box.y);
  const w = coord(box.w);
  const h = coord(box.h);
  if (x === null || y === null || w === null || h === null || w < 0 || h < 0) return null;
  return { x, y, w, h };
}

/** The raw value, cut to the per-value cap, as one line; null for a non-string. */
function rawValue(value: unknown, cap: number = INSPECT_LIMITS.value): string | null {
  const text = pageText(value, cap);
  return text ? text.toLowerCase() : null;
}

const PX = /^(-?(?:\d+(?:\.\d+)?|\.\d+))px$/u;
const KEYWORD = /^[a-z-]{1,24}$/u;

function round(value: number): number {
  return Math.round(value * 100) / 100;
}

function px(value: unknown, { negative = false } = {}): InspectPx {
  const text = rawValue(value);
  const match = text ? PX.exec(text) : null;
  if (!match) return null;
  const number = Number(match[1]);
  if (!Number.isFinite(number) || Math.abs(number) > INSPECT_LIMITS.coord) return null;
  if (!negative && number < 0) return null;
  return round(number);
}

function pxOrNormal(value: unknown, options?: { negative?: boolean }): InspectPx | "normal" {
  return rawValue(value) === "normal" ? "normal" : px(value, options);
}

function keyword(value: unknown): string | null {
  const text = rawValue(value);
  return text && KEYWORD.test(text) ? text : null;
}

function weight(value: unknown): number | null {
  const text = typeof value === "number" ? String(value) : rawValue(value);
  if (text === "normal") return 400;
  if (text === "bold") return 700;
  if (!text || !/^\d{1,4}$/u.test(text)) return null;
  const number = Number(text);
  return number >= 100 && number <= 1000 ? number : null;
}

function firstFamily(value: unknown): string | null {
  if (typeof value !== "string") return null;
  // The first family, with its quotes removed: `"Inter", system-ui` is Inter.
  const first = value.slice(0, 4096).split(",")[0] ?? "";
  const unquoted = first.trim().replace(/^(["'])(.*)\1$/su, "$2");
  return pageText(unquoted, INSPECT_LIMITS.family) || null;
}

// --- Colours -------------------------------------------------------------

function hex2(value: number): string {
  return Math.max(0, Math.min(255, Math.round(value)))
    .toString(16)
    .padStart(2, "0");
}

function toHex(r: number, g: number, b: number, alpha: number): string {
  const base = `#${hex2(r)}${hex2(g)}${hex2(b)}`;
  return alpha >= 1 ? base : `${base}${hex2(alpha * 255)}`;
}

/** A CSS number, a percentage scaled by `percentOf`, or `none` (0). */
function cssNumber(token: string, percentOf = 1): number | null {
  if (token === "none") return 0;
  const match = /^(-?(?:\d+(?:\.\d+)?|\.\d+)(?:e[+-]?\d+)?)(%)?$/u.exec(token);
  if (!match) return null;
  const number = Number(match[1]);
  if (!Number.isFinite(number)) return null;
  return match[2] ? (number / 100) * percentOf : number;
}

function alphaOf(token: string | undefined): number | null {
  if (token === undefined) return 1;
  const alpha = cssNumber(token, 1);
  return alpha !== null && alpha >= 0 && alpha <= 1 ? alpha : null;
}

/** The arguments of `name(...)`, split on commas or spaces, with the `/ alpha` part apart. */
function args(value: string, name: string): { parts: string[]; alpha?: string } | null {
  if (!value.startsWith(`${name}(`) || !value.endsWith(")")) return null;
  const inner = value.slice(name.length + 1, -1).trim();
  if (!inner) return null;
  if (inner.includes(",")) {
    const parts = inner.split(",").map((part) => part.trim());
    if (parts.some((part) => !part || /\s/u.test(part))) return null;
    if (parts.length === 4) return { parts: parts.slice(0, 3), alpha: parts[3] };
    return { parts };
  }
  const [main, alpha, ...rest] = inner.split("/").map((part) => part.trim());
  if (rest.length > 0 || main === undefined) return null;
  const parts = main.split(/\s+/u);
  return alpha === undefined ? { parts } : alpha ? { parts, alpha } : null;
}

function gammaEncode(linear: number): number {
  const sign = linear < 0 ? -1 : 1;
  const abs = Math.abs(linear);
  return sign * (abs <= 0.0031308 ? 12.92 * abs : 1.055 * abs ** (1 / 2.4) - 0.055);
}

function oklabToHex(l: number, a: number, b: number, alpha: number): string {
  const l_ = l + 0.3963377774 * a + 0.2158037573 * b;
  const m_ = l - 0.1055613458 * a - 0.0638541728 * b;
  const s_ = l - 0.0894841775 * a - 1.291485548 * b;
  const lc = l_ ** 3;
  const mc = m_ ** 3;
  const sc = s_ ** 3;
  const r = 4.0767416621 * lc - 3.3077115913 * mc + 0.2309699292 * sc;
  const g = -1.2684380046 * lc + 2.6097574011 * mc - 0.3413193965 * sc;
  const bl = -0.0041960863 * lc - 0.7034186147 * mc + 1.707614701 * sc;
  // Outside the sRGB gamut is clamped, not refused.
  return toHex(gammaEncode(r) * 255, gammaEncode(g) * 255, gammaEncode(bl) * 255, alpha);
}

function hue(token: string): number | null {
  if (token === "none") return 0;
  const match = /^(-?(?:\d+(?:\.\d+)?|\.\d+))(deg)?$/u.exec(token);
  const number = match ? Number(match[1]) : Number.NaN;
  return Number.isFinite(number) ? number : null;
}

/**
 * A computed colour as hex: `rgb()`/`rgba()` (comma or space syntax),
 * `color(srgb …)`, `oklch()`, `oklab()` and `transparent`. `#rrggbb`, or
 * `#rrggbbaa` below full alpha; null for anything else.
 */
export function cssColorToHex(value: string): string | null {
  if (typeof value !== "string") return null;
  const text = value.trim().toLowerCase();
  if (!text || text.length > 200) return null;
  if (text === "transparent") return "#00000000";
  const rgb = args(text, "rgb") ?? args(text, "rgba");
  if (rgb) {
    if (rgb.parts.length !== 3) return null;
    const channels = rgb.parts.map((part) => cssNumber(part, 255));
    const alpha = alphaOf(rgb.alpha);
    if (
      alpha === null ||
      channels.some((channel) => channel === null || channel < 0 || channel > 255)
    )
      return null;
    const [r, g, b] = channels as number[];
    return toHex(r!, g!, b!, alpha);
  }
  const color = args(text, "color");
  if (color) {
    if (color.parts[0] !== "srgb" || color.parts.length !== 4) return null;
    const channels = color.parts.slice(1).map((part) => cssNumber(part, 1));
    const alpha = alphaOf(color.alpha);
    if (alpha === null || channels.some((channel) => channel === null)) return null;
    const [r, g, b] = (channels as number[]).map(
      (channel) => Math.max(0, Math.min(1, channel)) * 255,
    );
    return toHex(r!, g!, b!, alpha);
  }
  const oklch = args(text, "oklch");
  if (oklch) {
    if (oklch.parts.length !== 3) return null;
    const l = cssNumber(oklch.parts[0]!, 1);
    const c = cssNumber(oklch.parts[1]!, 0.4);
    const h = hue(oklch.parts[2]!);
    const alpha = alphaOf(oklch.alpha);
    if (l === null || c === null || h === null || alpha === null) return null;
    const radians = (h * Math.PI) / 180;
    return oklabToHex(l, c * Math.cos(radians), c * Math.sin(radians), alpha);
  }
  const oklab = args(text, "oklab");
  if (oklab) {
    if (oklab.parts.length !== 3) return null;
    const l = cssNumber(oklab.parts[0]!, 1);
    const a = cssNumber(oklab.parts[1]!, 0.4);
    const b = cssNumber(oklab.parts[2]!, 0.4);
    const alpha = alphaOf(oklab.alpha);
    if (l === null || a === null || b === null || alpha === null) return null;
    return oklabToHex(l, a, b, alpha);
  }
  return null;
}

/** A colour in a function the parser recognises as a colour but doesn't convert. */
function isOtherColorSpace(value: unknown): boolean {
  const text = rawValue(value);
  return Boolean(
    text && /^(?:lab|lch|hwb|hsl|hsla|color)\(/u.test(text) && cssColorToHex(text) === null,
  );
}

function colorValue(value: unknown): string | null {
  const text = rawValue(value);
  return text ? cssColorToHex(text) : null;
}

// --- The element ---------------------------------------------------------

function parseValues(raw: Record<string, unknown>, rect: DesignRect): DesignInspectValues {
  const values: DesignInspectValues = {
    size: { width: round(rect.w), height: round(rect.h) },
    font: {
      family: firstFamily(raw.fontFamily),
      size: px(raw.fontSize),
      weight: weight(raw.fontWeight),
      lineHeight: pxOrNormal(raw.lineHeight),
      tracking: pxOrNormal(raw.letterSpacing, { negative: true }),
    },
    box: {
      padding: [
        px(raw.paddingTop),
        px(raw.paddingRight),
        px(raw.paddingBottom),
        px(raw.paddingLeft),
      ],
      display: keyword(raw.display),
      gap: { row: pxOrNormal(raw.rowGap), column: pxOrNormal(raw.columnGap) },
      align: keyword(raw.alignItems),
      justify: keyword(raw.justifyContent),
    },
    radius: [
      px(raw.radiusTopLeft),
      px(raw.radiusTopRight),
      px(raw.radiusBottomRight),
      px(raw.radiusBottomLeft),
    ],
    color: colorValue(raw.color),
    background: colorValue(raw.backgroundColor),
  };
  const other: NonNullable<DesignInspectValues["otherSpace"]> = {};
  if (values.color === null && isOtherColorSpace(raw.color)) other.color = true;
  if (values.background === null && isOtherColorSpace(raw.backgroundColor)) other.background = true;
  if (other.color || other.background) values.otherSpace = other;
  return values;
}

function lineNumber(value: unknown): number | null {
  return typeof value === "number" &&
    Number.isInteger(value) &&
    value > 0 &&
    value <= INSPECT_LIMITS.line
    ? value
    : null;
}

/** A page-reported source, cleaned: names single-line, a path only under `isAppSourcePath`. */
export function parseInspectSource(value: unknown): DesignInspectSource | null {
  const raw = record(value);
  if (!raw) return null;
  const source: DesignInspectSource = { owners: [] };
  const component = pageText(raw.component, INSPECT_LIMITS.component);
  if (component) source.component = component;
  if (Array.isArray(raw.owners)) {
    for (const owner of raw.owners.slice(0, INSPECT_LIMITS.owners)) {
      const name = pageText(owner, INSPECT_LIMITS.component);
      if (name) source.owners.push(name);
    }
  }
  // A line means nothing without its file, and a bad path drops both.
  if (isAppSourcePath(raw.path)) {
    source.path = raw.path;
    const line = lineNumber(raw.line);
    if (line !== null) source.line = line;
    if (raw.base === "workspace") source.base = "workspace";
  }
  return source;
}

/** One inspected element, parsed field by field (S119, S149); null when it can't be read. */
export function parseInspectedElement(raw: unknown): DesignInspectedElement | null {
  const value = record(raw);
  if (!value) return null;
  const rect = parseInspectRect(value.rect);
  if (!rect) return null;
  const selector = pageText(value.selector, INSPECT_LIMITS.selector);
  if (!selector) return null;
  const tag = pageText(value.tag, INSPECT_LIMITS.tag);
  if (!tag || !/^[a-z][a-z0-9-]*$/u.test(tag)) return null;
  const crumbs: string[] = [];
  if (Array.isArray(value.crumbs)) {
    for (const crumb of value.crumbs.slice(-64)) {
      const text = pageText(crumb, INSPECT_LIMITS.crumb);
      if (text) crumbs.push(text);
    }
  }
  const element: DesignInspectedElement = {
    selector,
    tag,
    text: pageText(value.text, INSPECT_LIMITS.text) ?? "",
    rect,
    crumbs: crumbs.slice(-INSPECT_LIMITS.crumbs),
    values: parseValues(record(value.values) ?? {}, rect),
    ownText: value.ownText === true,
  };
  const parentRect = parseInspectRect(value.parentRect);
  if (parentRect) element.parentRect = parentRect;
  const parent = parentRect && value.parent !== undefined ? parseElementBrief(value.parent) : null;
  if (parent) element.parent = parent;
  const steps = record(value.steps);
  if (steps) {
    element.steps = {
      parent: steps.parent === true,
      child: steps.child === true,
      previous: steps.previous === true,
      next: steps.next === true,
    };
  }
  if (value.source !== undefined) {
    const source = parseInspectSource(value.source);
    if (source) element.source = source;
  }
  if (value.editable === true) element.editable = true;
  return element;
}

/**
 * An element's selector, tag and text, cleaned like the rest of the reply; null
 * when it can't be read. A selector far over its cap is refused, not clipped:
 * a clipped selector would find a different element (4c, S196).
 */
export function parseElementBrief(raw: unknown): DesignElementBrief | null {
  const value = record(raw);
  if (
    !value ||
    typeof value.selector !== "string" ||
    value.selector.length > INSPECT_LIMITS.selector * 2
  )
    return null;
  const selector = pageText(value.selector, INSPECT_LIMITS.selector);
  if (!selector) return null;
  const tag = pageText(value.tag, INSPECT_LIMITS.tag)?.toLowerCase();
  if (!tag || !/^[a-z][a-z0-9-]*$/u.test(tag)) return null;
  return { selector, tag, text: pageText(value.text, INSPECT_LIMITS.text) ?? "" };
}

function requestIdOf(value: unknown): string | null {
  return typeof value === "string" && value.length > 0 && value.length <= INSPECT_LIMITS.requestId
    ? value
    : null;
}

/** `inspected` and `measured`, after either bridge's prefix is removed; null for anything else. */
export function parseInspectReply(type: string, raw: Record<string, unknown>): InspectReply | null {
  if (type === "inspected") {
    const requestId = requestIdOf(raw.requestId);
    if (!requestId) return null;
    if (raw.element === null) return { type, requestId, element: null };
    const element = parseInspectedElement(raw.element);
    return element ? { type, requestId, element } : null;
  }
  if (type === "measured") {
    const requestId = requestIdOf(raw.requestId);
    if (!requestId || typeof raw.contains !== "boolean") return null;
    if (raw.target === null) return { type, requestId, target: null, contains: false };
    const target = parseInspectRect(raw.target);
    if (!target) return null;
    const element = raw.element === undefined ? null : parseElementBrief(raw.element);
    return element
      ? { type, requestId, target, contains: raw.contains, element }
      : { type, requestId, target, contains: raw.contains };
  }
  return null;
}

// --- Measure -------------------------------------------------------------

export type DesignGaps =
  | { kind: "inside"; top: number; right: number; bottom: number; left: number }
  | { kind: "apart"; horizontal: number | null; vertical: number | null };

/**
 * The distances between the selected element and a target (S121): for a
 * target that contains it, the four distances to the target's inner edges;
 * otherwise the horizontal and vertical gaps, null on an axis where the boxes
 * overlap. Whole CSS px.
 */
export function measureGaps(
  selected: DesignRect,
  target: DesignRect,
  contains: boolean,
): DesignGaps {
  const right = (box: DesignRect) => box.x + box.w;
  const bottom = (box: DesignRect) => box.y + box.h;
  if (contains) {
    return {
      kind: "inside",
      top: Math.round(selected.y - target.y),
      right: Math.round(right(target) - right(selected)),
      bottom: Math.round(bottom(target) - bottom(selected)),
      left: Math.round(selected.x - target.x),
    };
  }
  const gap = (startA: number, endA: number, startB: number, endB: number): number | null => {
    if (endA <= startB) return Math.round(startB - endA);
    if (endB <= startA) return Math.round(startA - endB);
    return null;
  };
  return {
    kind: "apart",
    horizontal: gap(selected.x, right(selected), target.x, right(target)),
    vertical: gap(selected.y, bottom(selected), target.y, bottom(target)),
  };
}

/** The distances to the parent's edges, from the `inspected` reply; null without a parent rect. */
export function toParentGaps(element: DesignInspectedElement): DesignGaps | null {
  return element.parentRect ? measureGaps(element.rect, element.parentRect, true) : null;
}

/** Copy reference's one line: `<Component> · <path:line> · <selector> · <place> at <W×H>`, unknown parts left out. */
export function elementReference(input: {
  component?: string;
  source?: string;
  selector: string;
  place: string;
  viewport?: { width: number; height: number };
}): string {
  const parts = [
    pageText(input.component, INSPECT_LIMITS.component),
    pageText(input.source, 600),
    pageText(input.selector, INSPECT_LIMITS.selector),
  ].filter((part): part is string => Boolean(part));
  const place = pageText(input.place, 2048);
  const viewport =
    input.viewport &&
    Number.isFinite(input.viewport.width) &&
    Number.isFinite(input.viewport.height)
      ? ` at ${Math.round(input.viewport.width)}×${Math.round(input.viewport.height)}`
      : "";
  if (place) parts.push(`${place}${viewport}`);
  return parts.join(" · ");
}
