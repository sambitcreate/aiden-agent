// Names for split Checks rows and chips (design mode v2 Phase 5a, S280,
// S281, S283, S284). Rows of one token or one value are split by every field
// of their key, so when several share a name, each gets a suffix of exactly
// the key's fields that differ between them, and no two read alike.

import type { CodeDrift } from "./code-drift.js";
import type { TokenSource } from "./design-tokens.js";

/** One field of a split key: its value, and the words for it in a name. */
type Field<T> = { of(item: T): string; words(item: T): string };

const SOURCE_WORDS: Record<TokenSource, string> = {
  "design-md": "DESIGN.md scale",
  "css-vars": "CSS variable scale",
  frequency: "most-used scale",
  none: "no scale",
};

/**
 * Each item's suffix: empty when no other item has its name; otherwise the
 * words of each field whose value differs among the items sharing that name.
 */
export function splitSuffixes<T>(items: readonly T[], nameOf: (item: T) => string, fields: readonly Field<NoInfer<T>>[]): string[][] {
  const byName = new Map<string, T[]>();
  for (const item of items) byName.set(nameOf(item), [...(byName.get(nameOf(item)) ?? []), item]);
  return items.map((item) => {
    const siblings = byName.get(nameOf(item))!;
    if (siblings.length < 2) return [];
    return fields.filter((field) => new Set(siblings.map(field.of)).size > 1).map((field) => field.words(item));
  });
}

type DriftFields = Pick<CodeDrift, "cssVar" | "liveValue" | "designValue"> & { appRoot: string };

/** A drift's split key past its token (S280): variable, live value, DESIGN.md value and app root. */
export const DRIFT_FIELDS: readonly Field<DriftFields>[] = [
  { of: (drift) => drift.cssVar, words: (drift) => drift.cssVar },
  { of: (drift) => drift.liveValue, words: (drift) => `app ${drift.liveValue}` },
  { of: (drift) => drift.designValue, words: (drift) => `DESIGN.md ${drift.designValue}` },
  { of: (drift) => drift.appRoot, words: (drift) => `in ${drift.appRoot}` },
];

type GroupFields = { appRoot: string; source: TokenSource; nearest?: { name: string; text: string } };

/**
 * An off-scale group's split key past its value and property (S281): the
 * nearest token (its name and value, named together so "12px" is never
 * alone), the scale's source and the app root.
 */
export const GROUP_FIELDS: readonly Field<GroupFields>[] = [
  {
    of: (group) => (group.nearest ? `${group.nearest.name}\u0000${group.nearest.text}` : ""),
    words: (group) => (group.nearest ? `nearest ${group.nearest.name} ${group.nearest.text}` : "no nearest token"),
  },
  { of: (group) => group.source, words: (group) => SOURCE_WORDS[group.source] },
  { of: (group) => group.appRoot, words: (group) => `in ${group.appRoot}` },
];
