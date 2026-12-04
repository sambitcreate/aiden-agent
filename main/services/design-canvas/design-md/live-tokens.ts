/**
 * The running app's root CSS variables as a draft's second source (design
 * mode v2 Phase 5b, S240, S37).
 *
 * The variables are page data (S11): they are classified with 5a's
 * `classifyCssVars`, and only parsed values reach the draft (hex colours, px
 * lengths, and font families of plain characters), never a raw value. Every
 * group is capped before `draftDesignMd` sees it, so its 32 KiB bound, which
 * drops only colours, stays enough.
 */
import {
  classifyCssVars,
  type AppCssVar,
} from "../../../../renderer/shared/design-canvas/design-tokens.js";
import { DESIGN_SYSTEM_MAX_COLORS, DESIGN_SYSTEM_MAX_FONTS } from "./style-scan.js";
import { draftTokenName, type DesignTokenSnapshot } from "./draft.js";

export type LiveDraftTokens = Omit<DesignTokenSnapshot, "name">;

export const LIVE_DRAFT_LIMITS = { familyChars: 120, rounded: 8, spacing: 8 } as const;

/** A family a draft may carry: letters, digits, spaces, `_`, `.` and `-` only. */
const PLAIN_FAMILY = /^[\p{L}\p{N} _.-]+$/u;
const GENERIC_FAMILIES = new Set([
  "serif",
  "sans-serif",
  "monospace",
  "cursive",
  "fantasy",
  "math",
  "emoji",
  "fangsong",
  "system-ui",
  "ui-serif",
  "ui-sans-serif",
  "ui-monospace",
  "ui-rounded",
  "inherit",
  "initial",
  "unset",
  "revert",
]);

const pxValue = (px: number) => `${px}px`;

/** The page's variables as draft tokens (S240), each group capped. Pure. */
export function liveTokenSnapshot(
  vars: readonly AppCssVar[],
  rootFontSize: number,
): LiveDraftTokens {
  const classified = classifyCssVars(vars, rootFontSize);
  const colors: LiveDraftTokens["colors"] = [];
  const colorNames = new Set<string>();
  const rounded: NonNullable<LiveDraftTokens["rounded"]> = [];
  const spacing: NonNullable<LiveDraftTokens["spacing"]> = [];
  if (classified.spacingBase)
    spacing.push({ name: "unit", value: pxValue(classified.spacingBase.px) });
  for (const token of classified.tokens) {
    if (token.class === "color" && token.hex) {
      // Tailwind's --color-<n>, or shadcn's bare --<n>; Tailwind's own --tw-* are internals.
      if (token.name.startsWith("--tw-")) continue;
      const name = token.name.startsWith("--color-")
        ? token.name.slice("--color-".length)
        : token.name.slice(2);
      const key = draftTokenName(name);
      if (!key || colorNames.has(key) || colors.length >= DESIGN_SYSTEM_MAX_COLORS) continue;
      colorNames.add(key);
      colors.push({ name, value: token.hex });
      continue;
    }
    if (token.px === undefined) continue;
    if (token.class === "radius") {
      const match = /^--(?:radius|rounded)(?:-(.+))?$/u.exec(token.name);
      if (match && rounded.length < LIVE_DRAFT_LIMITS.rounded)
        rounded.push({ name: match[1] ?? "base", value: pxValue(token.px) });
    } else if (token.class === "spacing") {
      const match = /^--spacing-(.+)$/u.exec(token.name);
      if (match && spacing.length < LIVE_DRAFT_LIMITS.spacing)
        spacing.push({ name: match[1]!, value: pxValue(token.px) });
    }
  }
  const fonts: LiveDraftTokens["fonts"] = [];
  for (const token of classified.named) {
    if (
      token.class !== "fontFamily" ||
      !token.name.startsWith("--font-") ||
      fonts.length >= DESIGN_SYSTEM_MAX_FONTS
    )
      continue;
    const family = token.text.replace(/\s+/gu, " ").trim();
    if (
      family.length > LIVE_DRAFT_LIMITS.familyChars ||
      !PLAIN_FAMILY.test(family) ||
      GENERIC_FAMILIES.has(family.toLowerCase())
    )
      continue;
    fonts.push({ name: token.name.slice(2), family });
  }
  return { colors, fonts, rounded, spacing };
}

/**
 * `entries` with each live entry of the same name (through the draft's own
 * `tokenName`) merged in place by `replace`, then the other live entries
 * after them, at most `max` in all.
 */
function mergeByName<T extends { name: string | null }>(
  files: readonly T[],
  live: readonly T[],
  max: number,
  replace: (file: T, live: T) => T,
): T[] {
  const liveByName = new Map<string, T>();
  for (const entry of live) {
    const key = draftTokenName(entry.name);
    if (key && !liveByName.has(key)) liveByName.set(key, entry);
  }
  const used = new Set<string>();
  const merged = files.map((entry) => {
    const key = draftTokenName(entry.name);
    const match = key ? liveByName.get(key) : undefined;
    if (!match) return entry;
    used.add(key);
    return replace(entry, match);
  });
  for (const entry of live) {
    const key = draftTokenName(entry.name);
    if (key && used.has(key)) continue;
    if (key) used.add(key);
    merged.push(entry);
  }
  return merged.slice(0, max);
}

/**
 * The style files' snapshot with the live app's tokens (S240): a live colour
 * or font replaces the file's of the same name in place (a colour keeps the
 * file's dark value, since the probe reads the light scheme), and the rest
 * follow, capped at 16 colours, 4 fonts and 8 radii and spacings. Pure.
 */
export function mergeDraftSnapshots(
  files: DesignTokenSnapshot,
  live: LiveDraftTokens | null,
): DesignTokenSnapshot {
  if (!live) return files;
  const merged: DesignTokenSnapshot = {
    ...files,
    colors: mergeByName(files.colors, live.colors, DESIGN_SYSTEM_MAX_COLORS, (file, from) => ({
      ...file,
      value: from.value,
    })),
    fonts: mergeByName(files.fonts, live.fonts, DESIGN_SYSTEM_MAX_FONTS, (file, from) => ({
      ...file,
      family: from.family,
    })),
  };
  const rounded = mergeByName(
    files.rounded ?? [],
    live.rounded ?? [],
    LIVE_DRAFT_LIMITS.rounded,
    (file, from) => ({ ...file, value: from.value }),
  );
  const spacing = mergeByName(
    files.spacing ?? [],
    live.spacing ?? [],
    LIVE_DRAFT_LIMITS.spacing,
    (file, from) => ({ ...file, value: from.value }),
  );
  if (rounded.length > 0) merged.rounded = rounded;
  if (spacing.length > 0) merged.spacing = spacing;
  return merged;
}
