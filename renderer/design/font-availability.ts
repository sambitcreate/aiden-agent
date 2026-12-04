// Whether a DESIGN.md font family is installed here (design mode v2 Phase 5b,
// S236). The Styles frame never loads a font: no `@font-face`, `FontFace` or
// URL. A family that isn't installed falls back, and its row says so.
//
// `document.fonts.check` can't tell, because Chromium answers true for any
// system family it doesn't know. Instead a fixed probe string is measured on
// a 2D canvas in `"<family>", monospace` and `"<family>", serif` and compared
// with `monospace` and `serif` alone: equal widths on both mean the family
// fell back, so it isn't installed. Only the first family is probed, and only
// as `safeStylesFontFamily` quotes it, so `ctx.font` never sees a raw string.
// A measurer that throws counts as available: a broken canvas never claims a
// font is missing. Results are cached per family for the window's life.

import { isGenericFontFamily, safeStylesFontFamily } from "../shared/design-canvas/styles-frame";

export type FontMeasurer = (font: string, text: string) => number;

const PROBE_TEXT = "mmmmmmmmmmlli WMwQ@#0123456789";
const PROBE_SIZE = "72px";
const FALLBACKS = ["monospace", "serif"] as const;

let sharedContext: CanvasRenderingContext2D | null = null;

/** The default measurer: one shared 2D canvas context, made on first use. */
function canvasMeasure(font: string, text: string): number {
  if (!sharedContext) {
    if (typeof document === "undefined") throw new Error("No document to measure in.");
    sharedContext = document.createElement("canvas").getContext("2d");
    if (!sharedContext) throw new Error("No 2D canvas context.");
  }
  sharedContext.font = font;
  return sharedContext.measureText(text).width;
}

const caches = new WeakMap<FontMeasurer, Map<string, boolean>>();

function cacheFor(measure: FontMeasurer): Map<string, boolean> {
  let cache = caches.get(measure);
  if (!cache) {
    cache = new Map();
    caches.set(measure, cache);
  }
  return cache;
}

function differs(quoted: string, measure: FontMeasurer): boolean {
  return FALLBACKS.some(
    (fallback) =>
      measure(`${PROBE_SIZE} ${quoted}, ${fallback}`, PROBE_TEXT) !==
      measure(`${PROBE_SIZE} ${fallback}`, PROBE_TEXT),
  );
}

/**
 * Whether the first family of a `font-family` value is installed here. A
 * value `safeStylesFontFamily` refuses isn't, and isn't measured; generic
 * families always are.
 */
export function fontAvailable(family: string, measure: FontMeasurer = canvasMeasure): boolean {
  const first = safeStylesFontFamily(family)?.families[0];
  if (first === undefined) return false;
  if (isGenericFontFamily(first)) return true;
  const key = first.toLowerCase();
  const cache = cacheFor(measure);
  const known = cache.get(key);
  if (known !== undefined) return known;
  const quoted = safeStylesFontFamily(first)?.css;
  if (quoted === undefined) return false;
  let available: boolean;
  try {
    available = differs(quoted, measure);
  } catch {
    // Not cached, so a canvas that comes back later is asked again.
    return true;
  }
  cache.set(key, available);
  return available;
}
