// Code drift (design mode v2 Phase 5a, S222, S254): where a DESIGN.md token
// and the CSS variable the running app gives the same name disagree.
//
// The names a token exports to mirror @google/design.md 0.4.0's own
// emitters (`CssVarsEmitterHandler` and the Tailwind v4 serializer), so
// "Update code" means "make the CSS match what `design_system export`
// would write". `drift-names.test.ts` runs the real exports against
// `cssNamesFor`, so a pin that renames a prefix fails there.
//
// Drift is exact: colours compare as normalized hex and lengths within
// 0.01 px, not by ΔE (S220). A live value that doesn't parse (`calc()`, an
// unresolved `var()` chain) is never reported.

import {
  tokenColorToHex,
  tokenFamilyKey,
  tokenFirstFamily,
  tokenLengthPx,
  tokenUnitless,
  tokenWeight,
  clampRootFontSize,
  cleanDesignMdTokens,
  type AppCssVar,
  type DesignMdTokenWire,
} from "./design-tokens.js";

export type TypographyPart = "fontSize" | "lineHeight" | "letterSpacing" | "fontWeight" | "fontFamily";
export type CodeDrift = { token: string; designValue: string; cssVar: string; liveValue: string; frames: string[] };

export const DRIFT_LIMITS = { drifts: 40 } as const;

const TYPOGRAPHY_PREFIX: Record<TypographyPart, string> = {
  fontSize: "--text-",
  lineHeight: "--leading-",
  letterSpacing: "--tracking-",
  fontWeight: "--font-weight-",
  fontFamily: "--font-",
};
const PARTS: readonly TypographyPart[] = ["fontFamily", "fontSize", "fontWeight", "lineHeight", "letterSpacing"];

function dashed(name: string): string {
  return name.replace(/\./gu, "-");
}

/** The CSS custom properties 0.4.0's exports write for a token (and a typography part). */
export function cssNamesFor(tokenPath: string, part?: TypographyPart): string[] {
  const [group, ...rest] = tokenPath.split(".");
  const name = rest.join(".");
  if (!name) return [];
  switch (group) {
    case "colors":
      return name.includes(".") ? [`--color-${dashed(name)}`] : [`--color-${name}`, `--${name}`];
    case "rounded":
      return [`--rounded-${dashed(name)}`, `--radius-${dashed(name)}`];
    case "spacing":
      return [`--spacing-${dashed(name)}`];
    case "typography":
      return part ? [`${TYPOGRAPHY_PREFIX[part]}${dashed(name)}`] : [];
    default:
      return [];
  }
}

type Claim = { token: DesignMdTokenWire; part?: TypographyPart; name: string };

/** One comparable side: a hex, a px length, a family key or a weight. Null when it doesn't parse. */
type Comparable = { hex: string } | { px: number } | { family: string } | { weight: number };

function comparable(
  token: DesignMdTokenWire,
  part: TypographyPart | undefined,
  value: string,
  root: number,
): Comparable | null {
  if (token.path.startsWith("colors.")) {
    const hex = tokenColorToHex(value);
    return hex ? { hex } : null;
  }
  if (!part) {
    const px = tokenLengthPx(value, root);
    return px === null ? null : { px };
  }
  const levelSize = tokenLengthPx(token.parts?.fontSize, root);
  switch (part) {
    case "fontSize": {
      const px = tokenLengthPx(value, root);
      return px === null ? null : { px };
    }
    case "lineHeight": {
      const factor = tokenUnitless(value);
      if (factor !== null) return levelSize === null ? null : { px: Math.round(factor * levelSize * 100) / 100 };
      const px = tokenLengthPx(value, root, levelSize !== null ? { em: levelSize } : {});
      return px === null ? null : { px };
    }
    case "letterSpacing": {
      if (value.trim().toLowerCase() === "normal") return { px: 0 };
      const px = tokenLengthPx(value, root, { negative: true, ...(levelSize !== null ? { em: levelSize } : {}) });
      return px === null ? null : { px };
    }
    case "fontWeight": {
      const weight = tokenWeight(value);
      return weight === null ? null : { weight };
    }
    case "fontFamily": {
      const family = tokenFirstFamily(value);
      return family ? { family: tokenFamilyKey(family) } : null;
    }
  }
}

function same(a: Comparable, b: Comparable): boolean {
  if ("hex" in a && "hex" in b) return a.hex === b.hex;
  if ("px" in a && "px" in b) return Math.abs(a.px - b.px) <= 0.01;
  if ("family" in a && "family" in b) return a.family === b.family;
  if ("weight" in a && "weight" in b) return a.weight === b.weight;
  return true;
}

/**
 * The drifts on one frame. In a dark frame `colors.dark.<n>` claims the bare
 * names (`--color-<n>`, `--<n>`) ahead of `colors.<n>`, and in light
 * `colors.light.<n>` does; exported group names are always matched directly.
 * A token none of whose names the page defines is listed in `unused`, by path.
 */
export function codeDrifts(input: {
  tokens: readonly DesignMdTokenWire[];
  vars: readonly AppCssVar[];
  scheme: "light" | "dark";
  rootFontSize: number;
  frameId: string;
}): { drifts: CodeDrift[]; unused: string[] } {
  const root = clampRootFontSize(input.rootFontSize);
  const live = new Map<string, string>();
  for (const { name, value } of input.vars) if (!live.has(name)) live.set(name, value);
  const claimed = new Map<string, Claim>();
  const claim = (entry: Claim) => {
    if (!claimed.has(entry.name)) claimed.set(entry.name, entry);
  };
  // DESIGN.md is untrusted (S11): names and values are compared and shown single-line.
  const tokens = cleanDesignMdTokens(input.tokens).filter((token) => /^(?:colors|rounded|spacing|typography)\./u.test(token.path));
  // The scheme group goes first, for the bare names only.
  const group = `colors.${input.scheme}.`;
  for (const token of tokens) {
    if (token.path.startsWith(group) && token.kind === "color") {
      const bare = token.path.slice(group.length);
      if (!bare.includes(".")) for (const name of cssNamesFor(`colors.${bare}`)) claim({ token, name });
    }
  }
  const namesOf = (token: DesignMdTokenWire): Claim[] =>
    token.path.startsWith("typography.")
      ? token.kind === "typography" && token.parts
        ? PARTS.filter((part) => token.parts?.[part] !== undefined).flatMap((part) => cssNamesFor(token.path, part).map((name) => ({ token, part, name })))
        : []
      : token.path.startsWith("colors.") && token.kind !== "color"
        ? []
        : cssNamesFor(token.path).map((name) => ({ token, name }));
  for (const token of tokens) for (const entry of namesOf(token)) claim(entry);

  const drifts: CodeDrift[] = [];
  // Paths, not a count (S282): a check joins them across its pages.
  const unused: string[] = [];
  for (const token of tokens) {
    // What this token compares against: the names it won, scheme names first.
    const mine = [...claimed.values()].filter((entry) => entry.token === token);
    const own = namesOf(token);
    if (mine.length === 0 && own.length === 0) continue;
    if (![...mine, ...own].some((entry) => live.has(entry.name))) {
      if (!unused.includes(token.path)) unused.push(token.path);
      continue;
    }
    for (const entry of mine) {
      const liveValue = live.get(entry.name);
      if (liveValue === undefined) continue;
      const designValue = entry.part ? token.parts![entry.part]! : token.value;
      const design = comparable(token, entry.part, designValue, root);
      const actual = comparable(token, entry.part, liveValue, root);
      if (!design || !actual || same(design, actual)) continue;
      drifts.push({
        token: entry.part ? `${token.path}.${entry.part}` : token.path,
        designValue,
        cssVar: entry.name,
        liveValue,
        frames: [input.frameId],
      });
    }
  }
  return { drifts: drifts.slice(0, DRIFT_LIMITS.drifts), unused };
}

/**
 * Drifts across frames, joined by token, variable and both values, at most
 * 40 (S280): frames whose variable holds another value are another drift.
 */
export function mergeDrifts(lists: readonly CodeDrift[][]): CodeDrift[] {
  const merged = new Map<string, CodeDrift>();
  for (const list of lists) {
    for (const drift of list) {
      const key = driftKey(drift);
      const existing = merged.get(key);
      if (existing) {
        for (const frame of drift.frames) if (!existing.frames.includes(frame)) existing.frames.push(frame);
      } else if (merged.size < DRIFT_LIMITS.drifts) {
        merged.set(key, { ...drift, frames: [...drift.frames] });
      }
    }
  }
  return [...merged.values()];
}

/** A drift's identity (S280): token, variable and both values, so a row or chip names one live value. */
export function driftKey(drift: Pick<CodeDrift, "token" | "cssVar" | "designValue" | "liveValue">): string {
  return [drift.token, drift.cssVar, drift.designValue, drift.liveValue].join("\u0000");
}
