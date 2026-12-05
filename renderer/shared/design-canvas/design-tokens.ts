// The token core (design mode v2 Phase 5a, S215–S221, S257–S261): which
// values an app's design system names, where they come from, and whether a
// value the page reports is on a scale. Pure and shared, so the inspector,
// the consistency check and main's `design_inspect` judge the same way.
//
// Every input is untrusted: DESIGN.md text (S11) and page replies (S149)
// arrive here already bounded by their parsers, and nothing in this file
// decides a scope or a permission. A value that doesn't parse forms no
// scale entry and is never judged.

import { cssColorToHex, type DesignInspectValues } from "./inspect-values.js";
import { pageText } from "./page-text.js";
import type { DesignRect } from "./schema.js";

export type TokenClass = "color" | "radius" | "spacing" | "fontSize" | "lineHeight";
export type TokenSource = "design-md" | "css-vars" | "frequency" | "none";
export type DesignToken = {
  name: string;
  class: TokenClass | "fontFamily" | "fontWeight";
  px?: number;
  hex?: string;
  text: string;
};
export type TokenScale = {
  class: TokenClass;
  source: TokenSource;
  tokens: DesignToken[];
  spacingBase?: { name: string; px: number };
};
export type TokenSet = {
  scales: Record<TokenClass, TokenScale>;
  /** Font families and weights: named when they match, never off scale. */
  named: DesignToken[];
  rootFontSize: number;
};
export type AppCssVar = { name: string; value: string };
export type ScanProperty =
  | "padding"
  | "gap"
  | "radius"
  | "fontSize"
  | "lineHeight"
  | "color"
  | "backgroundColor";
export type ScanExample = { selector: string; tag: string; text: string; rect: DesignRect };
export type ScanGroup = {
  property: ScanProperty;
  value: string;
  count: number;
  examples: ScanExample[];
};

export type DesignMdTypographyPartsWire = {
  fontFamily?: string;
  fontSize?: string;
  fontWeight?: string;
  lineHeight?: string;
  letterSpacing?: string;
};
/** A structural copy of main's `DesignMdToken` (no main import from shared code). */
export type DesignMdTokenWire = {
  path: string;
  kind: string;
  value: string;
  parts?: DesignMdTypographyPartsWire;
};

export const TOKEN_CLASSES: readonly TokenClass[] = [
  "color",
  "radius",
  "spacing",
  "fontSize",
  "lineHeight",
];
export const SCAN_PROPERTIES: readonly ScanProperty[] = [
  "padding",
  "gap",
  "radius",
  "fontSize",
  "lineHeight",
  "color",
  "backgroundColor",
];

export const TOKEN_LIMITS = {
  vars: 400,
  varName: 100,
  varValue: 200,
  groups: 300,
  examples: 3,
  elements: 1500,
  frequencyCaps: { color: 12, spacing: 10, fontSize: 8, radius: 6, lineHeight: 8 } as Record<
    TokenClass,
    number
  >,
  frequencyCover: 0.8,
  lengthTolerancePx: 0.5,
  deltaE: 2,
  spacingBaseMax: 96,
  pillRadiusPx: 999,
} as const;

/** Which class a scan property is judged against (S259). */
export const SCAN_PROPERTY_CLASS: Record<ScanProperty, TokenClass> = {
  padding: "spacing",
  gap: "spacing",
  radius: "radius",
  fontSize: "fontSize",
  lineHeight: "lineHeight",
  color: "color",
  backgroundColor: "color",
};

function round(value: number): number {
  return Math.round(value * 100) / 100;
}

function pxText(px: number): string {
  return `${round(px)}px`;
}

// --- Colour ----------------------------------------------------------------

function hex2(value: number): string {
  return Math.max(0, Math.min(255, Math.round(value)))
    .toString(16)
    .padStart(2, "0");
}

function hexOf(r: number, g: number, b: number, alpha: number): string {
  const base = `#${hex2(r)}${hex2(g)}${hex2(b)}`;
  return alpha >= 1 ? base : `${base}${hex2(alpha * 255)}`;
}

const NUMBER = /^(-?(?:\d+(?:\.\d+)?|\.\d+))$/u;
const PERCENT = /^((?:\d+(?:\.\d+)?|\.\d+))%$/u;

function hueOf(token: string): number | null {
  const match = /^(-?(?:\d+(?:\.\d+)?|\.\d+))(deg)?$/u.exec(token);
  if (!match) return null;
  const value = Number(match[1]);
  return Number.isFinite(value) ? ((value % 360) + 360) % 360 : null;
}

function percentOf(token: string): number | null {
  const match = PERCENT.exec(token);
  if (!match) return null;
  const value = Number(match[1]);
  return value >= 0 && value <= 100 ? value / 100 : null;
}

function alphaOf(token: string | undefined): number | null {
  if (token === undefined) return 1;
  const percent = PERCENT.exec(token);
  const value = percent
    ? Number(percent[1]) / 100
    : NUMBER.test(token)
      ? Number(token)
      : Number.NaN;
  return Number.isFinite(value) && value >= 0 && value <= 1 ? value : null;
}

function hslToHex(h: number, s: number, l: number, alpha: number): string {
  // CSS Color 4's hsl-to-rgb.
  const f = (n: number) => {
    const k = (n + h / 30) % 12;
    const a = s * Math.min(l, 1 - l);
    return l - a * Math.max(-1, Math.min(k - 3, 9 - k, 1));
  };
  return hexOf(f(0) * 255, f(8) * 255, f(4) * 255, alpha);
}

/** `H S% L%` with an optional `/ A`, the parts already split. */
function hslParts(parts: string[], alpha: string | undefined): string | null {
  if (parts.length !== 3) return null;
  const h = hueOf(parts[0]!);
  const s = percentOf(parts[1]!);
  const l = percentOf(parts[2]!);
  const a = alphaOf(alpha);
  if (h === null || s === null || l === null || a === null) return null;
  return hslToHex(h, s, l, a);
}

function hslFunction(text: string): string | null {
  const match = /^hsla?\((.*)\)$/u.exec(text);
  if (!match) return null;
  const inner = match[1]!.trim();
  if (inner.includes(",")) {
    const parts = inner.split(",").map((part) => part.trim());
    if (parts.length !== 3 && parts.length !== 4) return null;
    return hslParts(parts.slice(0, 3), parts[3]);
  }
  const [main, alpha, ...rest] = inner.split("/").map((part) => part.trim());
  if (rest.length > 0 || !main || alpha === "") return null;
  return hslParts(main.split(/\s+/u), alpha);
}

function hexColor(text: string): string | null {
  const match = /^#([0-9a-f]{3,8})$/u.exec(text);
  if (!match) return null;
  let digits = match[1]!;
  if (digits.length === 3 || digits.length === 4)
    digits = [...digits].map((digit) => digit + digit).join("");
  if (digits.length !== 6 && digits.length !== 8) return null;
  if (digits.length === 8 && digits.endsWith("ff")) digits = digits.slice(0, 6);
  return `#${digits}`;
}

/**
 * A token's colour as `#rrggbb`, or `#rrggbbaa` below full alpha (S257):
 * hex of every length, `hsl()`/`hsla()` in comma and space syntax, shadcn's
 * bare `H S% L%` channels, and 4a's `cssColorToHex` for the rest. Null for
 * anything else, for out-of-range channels and for inputs over 200 characters.
 */
export function tokenColorToHex(value: string): string | null {
  if (typeof value !== "string" || value.length > 200) return null;
  const text = value.trim().toLowerCase();
  if (!text) return null;
  if (text.startsWith("#")) return hexColor(text);
  if (text.startsWith("hsl")) return hslFunction(text);
  if (/^[\d.-]/u.test(text)) {
    const [main, alpha, ...rest] = text.split("/").map((part) => part.trim());
    if (rest.length > 0 || !main || alpha === "") return null;
    return hslParts(main.split(/\s+/u), alpha);
  }
  return cssColorToHex(text);
}

function rgbOf(hex: string): [number, number, number, number] | null {
  const match = /^#([0-9a-f]{6})([0-9a-f]{2})?$/u.exec(hex);
  if (!match) return null;
  const rgb = match[1]!;
  return [
    parseInt(rgb.slice(0, 2), 16),
    parseInt(rgb.slice(2, 4), 16),
    parseInt(rgb.slice(4, 6), 16),
    match[2] ? parseInt(match[2], 16) / 255 : 1,
  ];
}

function alphaZero(hex: string): boolean {
  return rgbOf(hex)?.[3] === 0;
}

export type Lab = { L: number; a: number; b: number };

function linear(channel: number): number {
  const c = channel / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
}

// sRGB → XYZ under D65 (IEC 61966-2-1), and the D65 white the matrix implies.
const WHITE = { X: 0.95047, Y: 1, Z: 1.08883 };

function labF(t: number): number {
  const epsilon = 216 / 24389;
  const kappa = 24389 / 27;
  return t > epsilon ? Math.cbrt(t) : (kappa * t + 16) / 116;
}

/** CIE Lab (D65) of an sRGB hex colour; any alpha is ignored. Null for anything but `#rrggbb(aa)`. */
export function hexToLab(hex: string): Lab | null {
  const rgb = typeof hex === "string" ? rgbOf(hex.toLowerCase()) : null;
  if (!rgb) return null;
  const [r, g, b] = rgb.slice(0, 3).map(linear) as [number, number, number];
  const X = 0.4124564 * r + 0.3575761 * g + 0.1804375 * b;
  const Y = 0.2126729 * r + 0.7151522 * g + 0.072175 * b;
  const Z = 0.0193339 * r + 0.119192 * g + 0.9503041 * b;
  const fx = labF(X / WHITE.X);
  const fy = labF(Y / WHITE.Y);
  const fz = labF(Z / WHITE.Z);
  return { L: 116 * fy - 16, a: 500 * (fx - fy), b: 200 * (fy - fz) };
}

const DEG = Math.PI / 180;

/** CIEDE2000 (CIE 142-2001), with kL = kC = kH = 1. */
export function deltaE2000Lab(one: Lab, two: Lab): number {
  const { L: L1, a: a1, b: b1 } = one;
  const { L: L2, a: a2, b: b2 } = two;
  const C1 = Math.hypot(a1, b1);
  const C2 = Math.hypot(a2, b2);
  const Cbar = (C1 + C2) / 2;
  const G = 0.5 * (1 - Math.sqrt(Cbar ** 7 / (Cbar ** 7 + 25 ** 7)));
  const a1p = (1 + G) * a1;
  const a2p = (1 + G) * a2;
  const C1p = Math.hypot(a1p, b1);
  const C2p = Math.hypot(a2p, b2);
  const hp = (b: number, a: number) => {
    if (b === 0 && a === 0) return 0;
    const angle = Math.atan2(b, a) / DEG;
    return angle >= 0 ? angle : angle + 360;
  };
  const h1p = hp(b1, a1p);
  const h2p = hp(b2, a2p);
  const dLp = L2 - L1;
  const dCp = C2p - C1p;
  let dhp = 0;
  if (C1p * C2p !== 0) {
    dhp = h2p - h1p;
    if (dhp > 180) dhp -= 360;
    else if (dhp < -180) dhp += 360;
  }
  const dHp = 2 * Math.sqrt(C1p * C2p) * Math.sin((dhp / 2) * DEG);
  const Lbarp = (L1 + L2) / 2;
  const Cbarp = (C1p + C2p) / 2;
  let hbarp = h1p + h2p;
  if (C1p * C2p !== 0) {
    if (Math.abs(h1p - h2p) <= 180) hbarp = (h1p + h2p) / 2;
    else if (h1p + h2p < 360) hbarp = (h1p + h2p + 360) / 2;
    else hbarp = (h1p + h2p - 360) / 2;
  }
  const T =
    1 -
    0.17 * Math.cos((hbarp - 30) * DEG) +
    0.24 * Math.cos(2 * hbarp * DEG) +
    0.32 * Math.cos((3 * hbarp + 6) * DEG) -
    0.2 * Math.cos((4 * hbarp - 63) * DEG);
  const dTheta = 30 * Math.exp(-(((hbarp - 275) / 25) ** 2));
  const RC = 2 * Math.sqrt(Cbarp ** 7 / (Cbarp ** 7 + 25 ** 7));
  const SL = 1 + (0.015 * (Lbarp - 50) ** 2) / Math.sqrt(20 + (Lbarp - 50) ** 2);
  const SC = 1 + 0.045 * Cbarp;
  const SH = 1 + 0.015 * Cbarp * T;
  const RT = -Math.sin(2 * dTheta * DEG) * RC;
  const l = dLp / SL;
  const c = dCp / SC;
  const h = dHp / SH;
  return Math.sqrt(l * l + c * c + h * h + RT * c * h);
}

/** ΔE₀₀ between two hex colours, alpha ignored; Infinity when either doesn't parse. */
export function deltaE2000(a: string, b: string): number {
  const one = hexToLab(a);
  const two = hexToLab(b);
  return one && two ? deltaE2000Lab(one, two) : Number.POSITIVE_INFINITY;
}

// --- Lengths ----------------------------------------------------------------

const LENGTH = /^(-?(?:\d+(?:\.\d+)?|\.\d+))(px|rem|em)$/u;

/**
 * A single `px`, `rem` or `em` length, or `0`; null otherwise. `rem` is taken
 * against `root`, and `em` against `options.em` (a level's own font size)
 * or else `root`. Negative lengths only with `options.negative` (letter spacing).
 */
export function tokenLengthPx(
  value: string | undefined,
  root: number,
  options: { em?: number; negative?: boolean } = {},
): number | null {
  if (typeof value !== "string") return null;
  const text = value.trim().toLowerCase();
  if (text === "0") return 0;
  const match = LENGTH.exec(text);
  if (!match) return null;
  const amount = Number(match[1]);
  if (!Number.isFinite(amount) || Math.abs(amount) > 100_000 || (amount < 0 && !options.negative))
    return null;
  const unit = match[2] === "px" ? 1 : match[2] === "rem" ? root : (options.em ?? root);
  return round(amount * unit);
}

export function tokenUnitless(value: string | undefined): number | null {
  if (typeof value !== "string") return null;
  const text = value.trim();
  if (!NUMBER.test(text)) return null;
  const amount = Number(text);
  return Number.isFinite(amount) && amount >= 0 && amount <= 100 ? amount : null;
}

export function tokenFirstFamily(value: string): string | null {
  const first = (value.split(",")[0] ?? "")
    .trim()
    .replace(/^(["'])(.*)\1$/su, "$2")
    .trim();
  return first ? first : null;
}

export function tokenFamilyKey(value: string): string {
  return value.replace(/\s+/gu, " ").trim().toLowerCase();
}

export function tokenWeight(value: string | undefined): number | null {
  if (typeof value !== "string") return null;
  const text = value.trim().toLowerCase();
  if (text === "normal") return 400;
  if (text === "bold") return 700;
  if (!/^\d{1,4}$/u.test(text)) return null;
  const weight = Number(text);
  return weight >= 1 && weight <= 1000 ? weight : null;
}

export function clampRootFontSize(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 1 && value <= 200
    ? value
    : 16;
}

// --- DESIGN.md tokens (S216) -------------------------------------------------

const TYPOGRAPHY_PARTS = [
  "fontFamily",
  "fontSize",
  "fontWeight",
  "lineHeight",
  "letterSpacing",
] as const;

/**
 * DESIGN.md's tokens as single-line text (S11, S216): the file is untrusted,
 * and the reader only cuts its strings to length, so a newline, a line
 * separator or a bidi override in a name or value would reach the inspector,
 * the chips and `design_inspect`. A path that cleans to nothing is dropped.
 */
export function cleanDesignMdTokens(tokens: readonly DesignMdTokenWire[]): DesignMdTokenWire[] {
  const out: DesignMdTokenWire[] = [];
  for (const token of tokens) {
    const path = pageText(token.path, TOKEN_LIMITS.varValue);
    if (!path) continue;
    const clean: DesignMdTokenWire = {
      path,
      kind: pageText(token.kind, 40) ?? "",
      value: pageText(token.value, TOKEN_LIMITS.varValue) ?? "",
    };
    if (token.parts) {
      const parts: DesignMdTypographyPartsWire = {};
      for (const part of TYPOGRAPHY_PARTS) {
        const value = pageText(token.parts[part], TOKEN_LIMITS.varValue);
        if (value) parts[part] = value;
      }
      clean.parts = parts;
    }
    out.push(clean);
  }
  return out;
}

/** DESIGN.md's tokens by path into classes. No component tokens in 5a (S266). */
export function designMdTokens(
  tokens: readonly DesignMdTokenWire[],
  rootFontSize: number,
): DesignToken[] {
  const base = clampRootFontSize(rootFontSize);
  const out: DesignToken[] = [];
  for (const token of cleanDesignMdTokens(tokens)) {
    const path = token.path;
    if (path.startsWith("colors.") && token.kind === "color") {
      const hex = tokenColorToHex(token.value);
      if (hex && !alphaZero(hex)) out.push({ name: path, class: "color", hex, text: hex });
    } else if (path.startsWith("rounded.") || path.startsWith("spacing.")) {
      const px = tokenLengthPx(token.value, base);
      if (px !== null)
        out.push({
          name: path,
          class: path.startsWith("rounded.") ? "radius" : "spacing",
          px,
          text: pxText(px),
        });
    } else if (path.startsWith("typography.") && token.kind === "typography" && token.parts) {
      const parts = token.parts;
      const size = tokenLengthPx(parts.fontSize, base);
      if (size !== null)
        out.push({ name: `${path}.fontSize`, class: "fontSize", px: size, text: pxText(size) });
      const factor = tokenUnitless(parts.lineHeight);
      const lineHeight =
        factor !== null
          ? size !== null
            ? round(factor * size)
            : null
          : tokenLengthPx(parts.lineHeight, base, size !== null ? { em: size } : {});
      if (lineHeight !== null)
        out.push({
          name: `${path}.lineHeight`,
          class: "lineHeight",
          px: lineHeight,
          text: pxText(lineHeight),
        });
      const family = parts.fontFamily ? tokenFirstFamily(parts.fontFamily) : null;
      if (family) out.push({ name: `${path}.fontFamily`, class: "fontFamily", text: family });
      const weight = tokenWeight(parts.fontWeight);
      if (weight !== null)
        out.push({ name: `${path}.fontWeight`, class: "fontWeight", text: String(weight) });
    }
  }
  return out;
}

// --- CSS variables (S218, S260) ----------------------------------------------

function words(name: string): string[] {
  return name.replace(/^--/u, "").toLowerCase().split("-").filter(Boolean);
}

function hasPhrase(nameWords: readonly string[], phrase: string): boolean {
  const target = phrase.split("-");
  for (let start = 0; start + target.length <= nameWords.length; start += 1) {
    if (target.every((word, index) => nameWords[start + index] === word)) return true;
  }
  return false;
}

type LengthClass = Exclude<TokenClass, "color"> | "letterSpacing" | null;

/** S260's order, with letter spacing checked first and left out (review round 2, minor 1). */
export function lengthClassOf(name: string): LengthClass {
  const nameWords = words(name);
  const any = (...phrases: string[]) => phrases.some((phrase) => hasPhrase(nameWords, phrase));
  if (any("letter-spacing", "tracking")) return "letterSpacing";
  if (any("line-height", "leading")) return "lineHeight";
  if (any("font-size", "text", "fs")) return "fontSize";
  if (any("radius", "rounded")) return "radius";
  if (any("spacing", "space", "gap", "gutter")) return "spacing";
  return null;
}

/** The root's CSS variables as tokens: colours by value, lengths by name, Tailwind's `--spacing` as a base (S218). */
export function classifyCssVars(
  vars: readonly AppCssVar[],
  rootFontSize: number,
): { tokens: DesignToken[]; named: DesignToken[]; spacingBase?: { name: string; px: number } } {
  const base = clampRootFontSize(rootFontSize);
  const tokens: DesignToken[] = [];
  const named: DesignToken[] = [];
  let spacingBase: { name: string; px: number } | undefined;
  for (const { name, value } of vars) {
    const hex = tokenColorToHex(value);
    if (hex) {
      if (!alphaZero(hex)) tokens.push({ name, class: "color", hex, text: hex });
      continue;
    }
    const px = tokenLengthPx(value, base);
    const nameWords = words(name);
    if (px !== null) {
      if (name === "--spacing") {
        if (px > 0) spacingBase = { name, px };
        continue;
      }
      const cls = lengthClassOf(name);
      if (cls && cls !== "letterSpacing") tokens.push({ name, class: cls, px, text: pxText(px) });
      continue;
    }
    if (nameWords[0] === "font" && hasPhrase(nameWords, "font-weight")) {
      const weight = tokenWeight(value);
      if (weight !== null) named.push({ name, class: "fontWeight", text: String(weight) });
      continue;
    }
    if (nameWords[0] === "font" && !lengthClassOf(name)) {
      const family = tokenFirstFamily(value);
      if (family && !/^[\d.]/u.test(family))
        named.push({ name, class: "fontFamily", text: family });
    }
  }
  return spacingBase ? { tokens, named, spacingBase } : { tokens, named };
}

// --- The frequency scale (S219, S258) ------------------------------------------

type Use = { px?: number; hex?: string; count: number };

/** A scan value as a number or hex for its class, or null when it's always on or doesn't parse. */
function scanValue(property: ScanProperty, value: string): { px?: number; hex?: string } | null {
  const cls = SCAN_PROPERTY_CLASS[property];
  if (cls === "color") {
    const hex = tokenColorToHex(value);
    return hex && !alphaZero(hex) ? { hex: hex.slice(0, 7) } : null;
  }
  // Scans report computed values, which are always px.
  const px = scanPx(value);
  if (px === null || px === 0) return null;
  if (cls === "radius" && px >= TOKEN_LIMITS.pillRadiusPx) return null;
  return { px };
}

/** A computed `<n>px` value, or null. */
export function scanPx(value: string): number | null {
  const text = typeof value === "string" ? value.trim().toLowerCase() : "";
  return /px$/u.test(text) ? tokenLengthPx(text, 16) : null;
}

/** True for a value S220 says is always on scale; scans never send these (S258). */
export function alwaysOnScanValue(property: ScanProperty, value: string): boolean {
  const cls = SCAN_PROPERTY_CLASS[property];
  const text = value.trim().toLowerCase();
  if (cls === "color") {
    const hex = tokenColorToHex(text);
    return hex !== null && alphaZero(hex);
  }
  if (text === "normal") return true;
  const px = tokenLengthPx(text, 16);
  return px === 0 || (cls === "radius" && px !== null && px >= TOKEN_LIMITS.pillRadiusPx);
}

/** The most-used values per class: 80 % of uses or the class's cap, never a single use unless the class has under 5 (S219). */
export function frequencyScale(groups: readonly ScanGroup[]): Record<TokenClass, DesignToken[]> {
  const uses = new Map<TokenClass, Map<string, Use>>(TOKEN_CLASSES.map((cls) => [cls, new Map()]));
  for (const group of groups) {
    const parsed = scanValue(group.property, group.value);
    if (!parsed || !Number.isFinite(group.count) || group.count < 1) continue;
    const cls = SCAN_PROPERTY_CLASS[group.property];
    const key = parsed.hex ?? String(parsed.px);
    const bucket = uses.get(cls)!;
    const use = bucket.get(key) ?? { ...parsed, count: 0 };
    use.count += Math.floor(group.count);
    bucket.set(key, use);
  }
  const out = {} as Record<TokenClass, DesignToken[]>;
  for (const cls of TOKEN_CLASSES) {
    const list = [...uses.get(cls)!.values()].sort(
      (a, b) =>
        b.count - a.count ||
        (a.px !== undefined && b.px !== undefined
          ? a.px - b.px
          : (a.hex ?? "").localeCompare(b.hex ?? "")),
    );
    const total = list.reduce((sum, use) => sum + use.count, 0);
    const few = total < 5;
    const tokens: DesignToken[] = [];
    let covered = 0;
    for (const use of list) {
      if (tokens.length >= TOKEN_LIMITS.frequencyCaps[cls]) break;
      if (!few && covered >= TOKEN_LIMITS.frequencyCover * total) break;
      if (!few && use.count < 2) break;
      tokens.push(
        use.hex !== undefined
          ? { name: `used ${use.count}×`, class: cls, hex: use.hex, text: use.hex }
          : { name: `used ${use.count}×`, class: cls, px: use.px!, text: pxText(use.px!) },
      );
      covered += use.count;
    }
    out[cls] = tokens;
  }
  return out;
}

// --- The set (S215) -----------------------------------------------------------

/** Each class from its first source with tokens: DESIGN.md, then CSS variables, then the most-used values. */
export function buildTokenSet(input: {
  designMd?: readonly DesignMdTokenWire[];
  cssVars?: readonly AppCssVar[];
  groups?: readonly ScanGroup[];
  rootFontSize?: number;
}): TokenSet {
  const rootFontSize = clampRootFontSize(input.rootFontSize);
  const fromDesign = designMdTokens(input.designMd ?? [], rootFontSize);
  const fromVars = classifyCssVars(input.cssVars ?? [], rootFontSize);
  const frequency = input.groups && input.groups.length > 0 ? frequencyScale(input.groups) : null;
  const scales = {} as Record<TokenClass, TokenScale>;
  for (const cls of TOKEN_CLASSES) {
    const design = fromDesign.filter((token) => token.class === cls);
    const vars = fromVars.tokens.filter((token) => token.class === cls);
    const base = cls === "spacing" ? fromVars.spacingBase : undefined;
    if (design.length > 0) scales[cls] = { class: cls, source: "design-md", tokens: design };
    else if (vars.length > 0 || base)
      scales[cls] = {
        class: cls,
        source: "css-vars",
        tokens: vars,
        ...(base ? { spacingBase: base } : {}),
      };
    else if (frequency && frequency[cls].length > 0)
      scales[cls] = { class: cls, source: "frequency", tokens: frequency[cls] };
    else scales[cls] = { class: cls, source: "none", tokens: [] };
  }
  const named = [
    ...fromDesign.filter((token) => token.class === "fontFamily" || token.class === "fontWeight"),
    ...fromVars.named,
  ];
  return { scales, named, rootFontSize };
}

// --- Judging (S220) -------------------------------------------------------------

export type Judgement =
  | { on: true; token?: DesignToken }
  | { on: false; nearest?: DesignToken; transparent?: true };

function baseToken(scale: TokenScale, n: number): DesignToken {
  const base = scale.spacingBase!;
  const px = round(n * base.px);
  return { name: `${base.name} × ${n}`, class: scale.class, px, text: pxText(px) };
}

/** A length against a scale: within 0.5 px of a token (or a base multiple) is on; 0 and pills are always on. */
export function judgeLength(value: number, scale: TokenScale): Judgement {
  if (!Number.isFinite(value) || value === 0) return { on: true };
  if (scale.class === "radius" && value >= TOKEN_LIMITS.pillRadiusPx) return { on: true };
  const candidates: DesignToken[] = scale.tokens.filter((token) => token.px !== undefined);
  if (scale.spacingBase && scale.spacingBase.px > 0) {
    const ratio = value / scale.spacingBase.px;
    // Ties go to the smaller multiple.
    const n = Math.min(TOKEN_LIMITS.spacingBaseMax, Math.max(1, Math.ceil(ratio - 0.5)));
    candidates.push(baseToken(scale, n));
  }
  if (candidates.length === 0) return { on: true };
  let nearest = candidates[0]!;
  let distance = Math.abs(value - nearest.px!);
  for (const token of candidates.slice(1)) {
    const next = Math.abs(value - token.px!);
    if (next < distance) {
      nearest = token;
      distance = next;
    }
  }
  return distance <= TOKEN_LIMITS.lengthTolerancePx
    ? { on: true, token: nearest }
    : { on: false, nearest };
}

/** A colour against a scale by ΔE₀₀ (≤ 2 is on); a translucent one is compared on RGB alone, a transparent one is on. */
export function judgeColor(hex: string, scale: TokenScale): Judgement {
  const rgb = rgbOf(typeof hex === "string" ? hex.toLowerCase() : "");
  if (!rgb) return { on: true };
  if (rgb[3] === 0) return { on: true };
  const candidates = scale.tokens.filter((token) => token.hex);
  if (candidates.length === 0) return { on: true };
  const opaque = hex.slice(0, 7);
  let nearest = candidates[0]!;
  let distance = deltaE2000(opaque, nearest.hex!.slice(0, 7));
  for (const token of candidates.slice(1)) {
    const next = deltaE2000(opaque, token.hex!.slice(0, 7));
    if (next < distance) {
      nearest = token;
      distance = next;
    }
  }
  if (distance <= TOKEN_LIMITS.deltaE) return { on: true, token: nearest };
  return rgb[3] < 1 ? { on: false, nearest, transparent: true } : { on: false, nearest };
}

export type InspectRow =
  | "fontFamily"
  | "fontWeight"
  | "fontSize"
  | "lineHeight"
  | `padding.${0 | 1 | 2 | 3}`
  | "gap.row"
  | "gap.column"
  | `radius.${0 | 1 | 2 | 3}`
  | "color"
  | "background";
export type InspectRowJudgement = {
  row: InspectRow;
  token?: string;
  offScale?: {
    scale: TokenClass;
    source: TokenSource;
    nearest?: { name: string; text: string };
    transparent?: true;
  };
};

function rowJudgement(
  row: InspectRow,
  judgement: Judgement,
  scale: TokenScale,
): InspectRowJudgement | null {
  if (judgement.on) return judgement.token ? { row, token: judgement.token.name } : null;
  return {
    row,
    offScale: {
      scale: scale.class,
      source: scale.source,
      ...(judgement.nearest
        ? { nearest: { name: judgement.nearest.name, text: judgement.nearest.text } }
        : {}),
      ...(judgement.transparent ? { transparent: true as const } : {}),
    },
  };
}

function isFlexOrGrid(display: string | null): boolean {
  return display !== null && /(?:^|-)(?:flex|grid)$/u.test(display);
}

/** The inspector's row labels for one element (S221, S256): colour and type only with own text, gaps only on flex and grid. */
export function judgeInspectValues(
  values: DesignInspectValues,
  set: TokenSet,
  element: { ownText: boolean; display: string | null },
): InspectRowJudgement[] {
  const out: InspectRowJudgement[] = [];
  const push = (value: InspectRowJudgement | null) => {
    if (value) out.push(value);
  };
  const length = (
    row: InspectRow,
    value: number | "normal" | null,
    cls: Exclude<TokenClass, "color">,
  ) => {
    if (typeof value !== "number") return;
    push(rowJudgement(row, judgeLength(value, set.scales[cls]), set.scales[cls]));
  };
  const family = values.font.family ? tokenFamilyKey(values.font.family) : null;
  if (family) {
    const token = set.named.find(
      (item) => item.class === "fontFamily" && tokenFamilyKey(item.text) === family,
    );
    if (token) out.push({ row: "fontFamily", token: token.name });
  }
  if (values.font.weight !== null) {
    const token = set.named.find(
      (item) => item.class === "fontWeight" && Number(item.text) === values.font.weight,
    );
    if (token) out.push({ row: "fontWeight", token: token.name });
  }
  if (element.ownText) {
    length("fontSize", values.font.size, "fontSize");
    length("lineHeight", values.font.lineHeight, "lineHeight");
  }
  values.box.padding.forEach((value, index) =>
    length(`padding.${index as 0 | 1 | 2 | 3}`, value, "spacing"),
  );
  if (isFlexOrGrid(element.display ?? values.box.display)) {
    length("gap.row", values.box.gap.row, "spacing");
    length("gap.column", values.box.gap.column, "spacing");
  }
  values.radius.forEach((value, index) =>
    length(`radius.${index as 0 | 1 | 2 | 3}`, value, "radius"),
  );
  if (element.ownText && values.color)
    push(rowJudgement("color", judgeColor(values.color, set.scales.color), set.scales.color));
  if (values.background)
    push(
      rowJudgement("background", judgeColor(values.background, set.scales.color), set.scales.color),
    );
  return out;
}

const SOURCE_LABEL: Record<Exclude<TokenSource, "none">, string> = {
  "design-md": "DESIGN.md",
  "css-vars": "CSS variables",
  frequency: "most-used values",
};

/** One line naming each source once with its classes: "Tokens: DESIGN.md (colours, type), CSS variables (spacing)". */
export function tokenSourcesLine(set: TokenSet): string {
  const groups = new Map<Exclude<TokenSource, "none">, string[]>();
  const add = (source: TokenSource, label: string) => {
    if (source === "none") return;
    const list = groups.get(source) ?? [];
    list.push(label);
    groups.set(source, list);
  };
  add(set.scales.color.source, "colours");
  if (set.scales.fontSize.source === set.scales.lineHeight.source)
    add(set.scales.fontSize.source, "type");
  else {
    add(set.scales.fontSize.source, "font sizes");
    add(set.scales.lineHeight.source, "line heights");
  }
  add(set.scales.spacing.source, "spacing");
  add(set.scales.radius.source, "radii");
  if (groups.size === 0) return "Tokens: none found";
  const order: Array<Exclude<TokenSource, "none">> = ["design-md", "css-vars", "frequency"];
  return `Tokens: ${order
    .filter((source) => groups.has(source))
    .map((source) => `${SOURCE_LABEL[source]} (${groups.get(source)!.join(", ")})`)
    .join(", ")}`;
}

/** The words for a class in "Not on the … scale". */
export const TOKEN_CLASS_WORDS: Record<TokenClass, string> = {
  color: "colour",
  radius: "radius",
  spacing: "spacing",
  fontSize: "font size",
  lineHeight: "line height",
};

/** "Not on the spacing scale from DESIGN.md. Nearest: spacing.md (16px)." */
export function offScaleDescription(
  offScale: NonNullable<InspectRowJudgement["offScale"]>,
): string {
  const source = offScale.source === "none" ? "" : ` from ${SOURCE_LABEL[offScale.source]}`;
  const nearest = offScale.nearest
    ? ` Nearest: ${offScale.nearest.name} (${offScale.nearest.text}).`
    : "";
  const transparent = offScale.transparent ? " Compared without its transparency." : "";
  return `Not on the ${TOKEN_CLASS_WORDS[offScale.scale]} scale${source}.${nearest}${transparent}`;
}
