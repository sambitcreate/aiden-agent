// The Styles frame's view model (design mode v2 Phase 5b, S236, S237, S239):
// what the frame draws from a `designCanvas:designSystem` reply, and from a
// live app's root CSS variables when there's no DESIGN.md. Pure and shared.
//
// Everything here is the file's or the page's content (S11, S149). Main has
// bounded the reply already; this bounds it again, field by field, so a
// changed reply can't widen what the frame draws. Values are drawn as text.
// A font family reaches CSS only through `safeStylesFontFamily`, which
// refuses the whole value on any character outside a plain family name.

import { isComponentCanvasFile, isComponentExportName } from "./component-card-id.js";
import {
  classifyCssVars,
  tokenColorToHex,
  tokenLengthPx,
  tokenUnitless,
  tokenWeight,
  type AppCssVar,
  type DesignMdTokenWire,
  type TokenClass,
} from "./design-tokens.js";

/** A structural copy of main's `ProseBlock` (design-md/prose.ts); shared code doesn't import main. */
export type StylesProseBlock = { type: "p" | "li"; text: string };
/** A structural copy of main's `DesignMdComponent`; `kind` is "unresolved" for a reference that didn't resolve. */
export type DesignMdComponentWire = {
  name: string;
  properties: { name: string; kind: string; value: string }[];
};
/** A structural copy of main's `DesignMdComponentRef` (6b, S397, n4). */
export type DesignMdComponentRefWire = {
  file: string;
  exportName?: string;
  componentName?: string;
  status: "ok" | "missing" | "unreadable";
};

/**
 * The ok/status arm of `designCanvas:designSystem`'s reply, as this model
 * reads it: a structural copy of renderer/lib/ipc.ts's `DesignSystemReply`
 * (shared code doesn't import `renderer/lib`). `components` and `prose` are
 * optional, so a reply from before S237 reads as having neither.
 */
export type StylesDesignSystemReply = {
  status: string;
  appRoot: string;
  path?: string;
  hash?: string;
  tokens?: DesignMdTokenWire[];
  summary?: { errors: number; warnings: number; infos: number };
  sections?: string[];
  findings?: { severity: string; rule?: string; path?: string; message: string }[];
  components?: DesignMdComponentWire[];
  prose?: { overview?: StylesProseBlock[]; dosAndDonts?: StylesProseBlock[] };
  componentRefs?: DesignMdComponentRefWire[];
  target?: string;
};

export type StylesColor = { token: string; hex: string; alpha: boolean };
export type StylesFontFamily =
  | { status: "ok"; css: string; first: string }
  | { status: "refused" }
  | { status: "none" };
export type StylesTypeLevel = {
  token: string;
  family: StylesFontFamily;
  /** Drawing values: clamped, with `text` keeping the file's own. */
  px: { size?: number; lineHeight?: number; letterSpacing?: number };
  /** A parsed weight (1–1000), safe to set as `font-weight`. */
  weight?: string;
  text: string;
};
/** A component property; `hex` only for a colour value that parses. */
export type StylesComponentProperty = { name: string; kind: string; value: string; hex?: string };
export type StylesComponent = { name: string; properties: StylesComponentProperty[] };
export type StylesComponentRef = {
  file: string;
  exportName?: string;
  componentName?: string;
  status: "ok" | "missing" | "unreadable";
};
export type StylesFindingSeverity = "error" | "warning" | "info";
export type StylesModel = {
  colors: {
    base: StylesColor[];
    schemes: { name: string; light?: StylesColor; dark?: StylesColor }[];
  };
  type: StylesTypeLevel[];
  rounded: { token: string; px: number | null; text: string }[];
  spacing: { token: string; px: number | null; text: string }[];
  components: StylesComponent[];
  componentRefs: StylesComponentRef[];
  prose: { overview: StylesProseBlock[]; dosAndDonts: StylesProseBlock[] };
  findings: { severity: StylesFindingSeverity; rule?: string; path?: string; message: string }[];
};

export type CssVarSnapshot = {
  colors: StylesColor[];
  /** Lengths from the root's variables, plus Tailwind's bare `--spacing` as `{ name: "unit", class: "spacing" }`. */
  lengths: { name: string; class: TokenClass; px: number }[];
  /** `--font-*` families, first family only, as text; never applied as a font. */
  fonts: { name: string; text: string }[];
  /** Font weights and everything unclassified. */
  other: number;
};

/** The reply's bounds again (S237's caps, main's reader caps and the handler's 50 findings). */
export const STYLES_MODEL_LIMITS = {
  tokens: 300,
  text: 200,
  message: 300,
  findings: 50,
  components: 40,
  properties: 20,
  proseBlocks: 60,
  proseText: 4096,
  vars: 400,
} as const;

/** S236's drawing ranges, in px. */
export const STYLES_DRAW_RANGES = {
  size: { min: 6, max: 96 },
  radius: { min: 0, max: 48 },
  spacing: { min: 0, max: 480 },
  /** Not in S236: bounds so a hostile line height or tracking can't blow up the sample line. */
  lineHeight: { min: 0, max: 192 },
  letterSpacing: { min: -48, max: 48 },
} as const;

/** The frame isn't a page and has no root font size of its own (S236). */
const FRAME_ROOT_PX = 16;

const FONT_FAMILY_LIMITS = { families: 8, chars: 200 } as const;
const FAMILY_NAME = /^[A-Za-z0-9 _.-]{1,100}$/u;

/** CSS generic family keywords: written bare, and always available (S236). */
export const STYLES_GENERIC_FAMILIES: ReadonlySet<string> = new Set([
  "serif",
  "sans-serif",
  "monospace",
  "cursive",
  "fantasy",
  "system-ui",
  "ui-serif",
  "ui-sans-serif",
  "ui-monospace",
  "ui-rounded",
  "math",
  "emoji",
  "fangsong",
]);

export function isGenericFontFamily(family: string): boolean {
  return STYLES_GENERIC_FAMILIES.has(family.toLowerCase());
}

function unquote(family: string): string {
  if (family.length >= 2) {
    const first = family[0];
    if ((first === '"' || first === "'") && family[family.length - 1] === first)
      return family.slice(1, -1).trim();
  }
  return family;
}

/**
 * A `font-family` value safe to set, or null when any family in it isn't a
 * plain name (S236). At most 8 families and 200 characters; each is trimmed,
 * loses one balanced pair of outer quotes, and must then be letters, digits,
 * spaces, `_`, `.` or `-`. Generics come out bare, every other family in
 * double quotes. `families` are the names without quotes.
 */
export function safeStylesFontFamily(input: string): { css: string; families: string[] } | null {
  if (typeof input !== "string" || input.length > FONT_FAMILY_LIMITS.chars) return null;
  const parts = input.split(",");
  if (parts.length > FONT_FAMILY_LIMITS.families) return null;
  const families: string[] = [];
  for (const part of parts) {
    const family = unquote(part.trim());
    if (!FAMILY_NAME.test(family)) return null;
    families.push(family);
  }
  const css = families
    .map((family) => (isGenericFontFamily(family) ? family : `"${family}"`))
    .join(", ");
  return { css, families };
}

function clamp(value: number, range: { min: number; max: number }): number {
  return Math.min(range.max, Math.max(range.min, value));
}

/**
 * A length as drawn in the frame: `px`, `rem` or `em` (both at 16px), or `0`,
 * clamped to the kind's range (size 6–96, radius 0–48, spacing 0–480). Null
 * for anything else (`calc()`, keywords), which is shown as text only.
 */
export function drawnPx(text: string, kind: "size" | "radius" | "spacing"): number | null {
  const px = tokenLengthPx(text, FRAME_ROOT_PX, { negative: true });
  return px === null ? null : clamp(px, STYLES_DRAW_RANGES[kind]);
}

function text(value: unknown, max: number = STYLES_MODEL_LIMITS.text): string | null {
  return typeof value === "string" ? value.slice(0, max) : null;
}

function colorOf(token: string, value: string): StylesColor | null {
  const hex = tokenColorToHex(value);
  return hex ? { token, hex, alpha: hex.length === 9 } : null;
}

function familyOf(value: unknown): StylesFontFamily {
  if (typeof value !== "string" || !value.trim()) return { status: "none" };
  const safe = safeStylesFontFamily(value);
  return safe ? { status: "ok", css: safe.css, first: safe.families[0]! } : { status: "refused" };
}

function typeLevel(token: string, value: string, parts: unknown): StylesTypeLevel {
  const fields = parts && typeof parts === "object" ? (parts as Record<string, unknown>) : {};
  const part = (key: string) => text(fields[key]) ?? undefined;
  const px: StylesTypeLevel["px"] = {};
  const size = drawnPx(part("fontSize") ?? "", "size");
  if (size !== null) px.size = size;
  // Line height and tracking follow the drawn size, so the sample keeps its proportions.
  const em = size ?? FRAME_ROOT_PX;
  const factor = tokenUnitless(part("lineHeight"));
  const lineHeight =
    factor !== null ? factor * em : tokenLengthPx(part("lineHeight"), FRAME_ROOT_PX, { em });
  if (lineHeight !== null)
    px.lineHeight = clamp(Math.round(lineHeight * 100) / 100, STYLES_DRAW_RANGES.lineHeight);
  const letterSpacing = tokenLengthPx(part("letterSpacing"), FRAME_ROOT_PX, { em, negative: true });
  if (letterSpacing !== null)
    px.letterSpacing = clamp(letterSpacing, STYLES_DRAW_RANGES.letterSpacing);
  const weight = tokenWeight(part("fontWeight"));
  return {
    token,
    family: familyOf(fields.fontFamily),
    px,
    ...(weight !== null ? { weight: String(weight) } : {}),
    text: value,
  };
}

function schemeOf(rest: string): { scheme: "light" | "dark"; name: string } | null {
  for (const scheme of ["light", "dark"] as const) {
    if (rest.startsWith(`${scheme}.`) && rest.length > scheme.length + 1)
      return { scheme, name: rest.slice(scheme.length + 1) };
  }
  return null;
}

function listOf(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

function field(value: unknown, key: string): unknown {
  return value && typeof value === "object" ? (value as Record<string, unknown>)[key] : undefined;
}

function componentsOf(value: unknown): StylesComponent[] {
  const out: StylesComponent[] = [];
  for (const entry of listOf(value).slice(0, STYLES_MODEL_LIMITS.components)) {
    const name = text(field(entry, "name"));
    if (name === null) continue;
    const properties: StylesComponentProperty[] = [];
    for (const property of listOf(field(entry, "properties")).slice(
      0,
      STYLES_MODEL_LIMITS.properties,
    )) {
      const propertyName = text(field(property, "name"));
      const kind = text(field(property, "kind"));
      const propertyValue = text(field(property, "value"));
      if (propertyName === null || kind === null || propertyValue === null) continue;
      const hex = kind === "color" ? tokenColorToHex(propertyValue) : null;
      properties.push({ name: propertyName, kind, value: propertyValue, ...(hex ? { hex } : {}) });
    }
    out.push({ name, properties });
  }
  return out;
}

function proseOf(value: unknown): StylesProseBlock[] {
  const out: StylesProseBlock[] = [];
  for (const block of listOf(value).slice(0, STYLES_MODEL_LIMITS.proseBlocks)) {
    const type = field(block, "type");
    const body = text(field(block, "text"), STYLES_MODEL_LIMITS.proseText);
    if ((type === "p" || type === "li") && body !== null) out.push({ type, text: body });
  }
  return out;
}

function findingsOf(value: unknown): StylesModel["findings"] {
  const out: StylesModel["findings"] = [];
  for (const finding of listOf(value).slice(0, STYLES_MODEL_LIMITS.findings)) {
    const message = text(field(finding, "message"), STYLES_MODEL_LIMITS.message);
    if (message === null) continue;
    const raw = field(finding, "severity");
    const severity: StylesFindingSeverity = raw === "error" || raw === "warning" ? raw : "info";
    const rule = text(field(finding, "rule"));
    const path = text(field(finding, "path"));
    out.push({
      severity,
      ...(rule !== null ? { rule } : {}),
      ...(path !== null ? { path } : {}),
      message,
    });
  }
  return out;
}

/** Re-bounds `componentRefs` from a DESIGN.md reply (S397, m9, n4). Usable on both `ok` and lint-failure replies. */
export function stylesComponentRefs(value: unknown): StylesComponentRef[] {
  const out: StylesComponentRef[] = [];
  const seen = new Set<string>();
  for (const entry of listOf(value)) {
    if (out.length >= STYLES_MODEL_LIMITS.components) break;
    const rawFile = field(entry, "file");
    if (!isComponentCanvasFile(rawFile)) continue;
    const rawExport = field(entry, "exportName");
    let exportName: string | undefined;
    if (rawExport !== undefined) {
      if (!isComponentExportName(rawExport)) continue;
      exportName = rawExport;
    }
    const rawStatus = field(entry, "status");
    if (rawStatus !== "ok" && rawStatus !== "missing" && rawStatus !== "unreadable") continue;
    const componentName = text(field(entry, "componentName"))?.trim() || undefined;
    const key = `${rawFile}\0${exportName ?? ""}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push({
      file: rawFile,
      ...(exportName ? { exportName } : {}),
      ...(componentName ? { componentName } : {}),
      status: rawStatus,
    });
  }
  return out;
}

/** What the Styles frame draws from a DESIGN.md reply (S236). Sections with nothing to show are empty lists. */
export function stylesModel(reply: StylesDesignSystemReply): StylesModel {
  const model: StylesModel = {
    colors: { base: [], schemes: [] },
    type: [],
    rounded: [],
    spacing: [],
    components: componentsOf(reply.components),
    componentRefs: stylesComponentRefs(reply.componentRefs),
    prose: {
      overview: proseOf(reply.prose?.overview),
      dosAndDonts: proseOf(reply.prose?.dosAndDonts),
    },
    findings: findingsOf(reply.findings),
  };
  const schemes = new Map<string, StylesModel["colors"]["schemes"][number]>();
  for (const token of listOf(reply.tokens).slice(0, STYLES_MODEL_LIMITS.tokens)) {
    const path = text(field(token, "path"));
    const value = text(field(token, "value"));
    if (path === null || value === null) continue;
    if (path.startsWith("colors.")) {
      const color = colorOf(path, value);
      if (!color) continue;
      const scheme = schemeOf(path.slice("colors.".length));
      if (!scheme) {
        model.colors.base.push(color);
        continue;
      }
      let row = schemes.get(scheme.name);
      if (!row) {
        row = { name: scheme.name };
        schemes.set(scheme.name, row);
        model.colors.schemes.push(row);
      }
      if (!row[scheme.scheme]) row[scheme.scheme] = color;
    } else if (path.startsWith("typography.")) {
      if (field(token, "kind") === "typography")
        model.type.push(typeLevel(path, value, field(token, "parts")));
    } else if (path.startsWith("rounded.")) {
      model.rounded.push({ token: path, px: drawnPx(value, "radius"), text: value });
    } else if (path.startsWith("spacing.")) {
      model.spacing.push({ token: path, px: drawnPx(value, "spacing"), text: value });
    }
  }
  return model;
}

function isLengthClass(value: string): value is Exclude<TokenClass, "color"> {
  return (
    value === "radius" || value === "spacing" || value === "fontSize" || value === "lineHeight"
  );
}

/** A live app's root CSS variables, for a frame with no DESIGN.md (S239), through 5a's `classifyCssVars`. */
export function cssVarSnapshot(vars: readonly AppCssVar[], rootFontSize: number): CssVarSnapshot {
  const bounded = vars.slice(0, STYLES_MODEL_LIMITS.vars);
  const classified = classifyCssVars(bounded, rootFontSize);
  const colors: StylesColor[] = [];
  const lengths: CssVarSnapshot["lengths"] = [];
  for (const token of classified.tokens) {
    if (token.class === "color" && token.hex)
      colors.push({ token: token.name, hex: token.hex, alpha: token.hex.length === 9 });
    else if (isLengthClass(token.class) && token.px !== undefined)
      lengths.push({ name: token.name, class: token.class, px: token.px });
  }
  if (classified.spacingBase)
    lengths.push({ name: "unit", class: "spacing", px: classified.spacingBase.px });
  const fonts = classified.named
    .filter((token) => token.class === "fontFamily")
    .map((token) => ({ name: token.name, text: token.text }));
  const shown = colors.length + lengths.length + fonts.length;
  return { colors, lengths, fonts, other: Math.max(0, bounded.length - shown) };
}
