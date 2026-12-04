// Names for split Checks rows and chips (design mode v2 Phase 5a, S280,
// S281, S283–S286). Rows of one token or one value are split by every field
// of their key, so when several share a name, each gets a suffix of exactly
// the key's fields that differ between them, and no two read alike. Fields
// are compared in full; a long one is shown around where it first differs.
// Last, `uniqueNames` numbers any rendered names that still match (S286).

import type { CodeDrift } from "./code-drift.js";
import type { TokenSource } from "./design-tokens.js";

/** One field of a split key: its full value, and the words for it in a name given the shown value. */
type Field<T> = { of(item: T): string; words(item: T, shown: string): string };

/** The most of one field's value a name shows. */
export const SPLIT_VALUE_CHARS = 64;
const HEAD = 12;
const BEFORE = 8;

/**
 * `text` in at most `cap` characters, keeping in view where it first differs
 * from any of `others`: the whole of a short value, the start of one that
 * differs early, or its start, an ellipsis and the part from just before the
 * difference. Cuts fall between code points.
 */
export function excerpt(text: string, others: readonly string[], cap = SPLIT_VALUE_CHARS): string {
  const chars = Array.from(text);
  if (chars.length <= cap) return text;
  let at = chars.length;
  for (const other of others) {
    if (other === text) continue;
    const theirs = Array.from(other);
    let index = 0;
    while (index < chars.length && index < theirs.length && chars[index] === theirs[index])
      index += 1;
    at = Math.min(at, index);
  }
  if (at < cap - 1) return `${chars.slice(0, cap - 1).join("")}…`;
  const start = Math.max(HEAD, at - BEFORE);
  const room = cap - HEAD - 2;
  const end = Math.min(chars.length, start + room);
  return `${chars.slice(0, HEAD).join("")}…${chars.slice(start, end).join("")}${end < chars.length ? "…" : ""}`;
}

const SOURCE_WORDS: Record<TokenSource, string> = {
  "design-md": "DESIGN.md scale",
  "css-vars": "CSS variable scale",
  frequency: "most-used scale",
  none: "no scale",
};

/**
 * Each item's suffix, for reading: empty when no other item has its name;
 * otherwise the words of each field whose full value differs among the items
 * sharing that name, shown around the difference. Values can contain the
 * separators a name joins these with, so this never promises uniqueness:
 * `uniqueNames` on the rendered strings does (S286).
 */
export function splitSuffixes<T>(
  items: readonly T[],
  nameOf: (item: T) => string,
  fields: readonly Field<NoInfer<T>>[],
): string[][] {
  const byName = new Map<string, T[]>();
  for (const item of items) byName.set(nameOf(item), [...(byName.get(nameOf(item)) ?? []), item]);
  return items.map((item) => {
    const siblings = byName.get(nameOf(item))!;
    if (siblings.length < 2) return [];
    return fields
      .filter((field) => new Set(siblings.map(field.of)).size > 1)
      .map((field) => field.words(item, excerpt(field.of(item), siblings.map(field.of))));
  });
}

/**
 * The rendered names made unique (S286), the guarantee behind every split
 * row's and chip's name: each set of identical strings becomes "name (1 of
 * n)" … "name (n of n)" in list order, whatever made them alike. A numbered
 * name that would match another name, or one of `reserved` (fixed button
 * names), is numbered again until it doesn't.
 */
export function uniqueNames(names: readonly string[], reserved: readonly string[] = []): string[] {
  const total = new Map<string, number>();
  for (const name of names) total.set(name, (total.get(name) ?? 0) + 1);
  const taken = new Set([...reserved, ...names.filter((name) => total.get(name) === 1)]);
  const seen = new Map<string, number>();
  return names.map((name) => {
    const count = total.get(name)!;
    if (count === 1 && !reserved.includes(name)) return name;
    const position = (seen.get(name) ?? 0) + 1;
    seen.set(name, position);
    let unique = `${name} (${position} of ${count})`;
    while (taken.has(unique)) unique = `${unique} (${position} of ${count})`;
    taken.add(unique);
    return unique;
  });
}

type DriftFields = Pick<CodeDrift, "cssVar" | "liveValue" | "designValue"> & { appRoot: string };

/** A drift's split key past its token (S280): variable, live value, DESIGN.md value and app root. */
export const DRIFT_FIELDS: readonly Field<DriftFields>[] = [
  { of: (drift) => drift.cssVar, words: (_drift, shown) => shown },
  { of: (drift) => drift.liveValue, words: (_drift, shown) => `app ${shown}` },
  { of: (drift) => drift.designValue, words: (_drift, shown) => `DESIGN.md ${shown}` },
  { of: (drift) => drift.appRoot, words: (_drift, shown) => `in ${shown}` },
];

type GroupFields = {
  appRoot: string;
  source: TokenSource;
  nearest?: { name: string; text: string };
};

/**
 * An off-scale group's split key past its value and property (S281): the
 * nearest token (its name and value, named together so "12px" is never
 * alone), the scale's source and the app root.
 */
export const GROUP_FIELDS: readonly Field<GroupFields>[] = [
  {
    of: (group) => (group.nearest ? `${group.nearest.name} ${group.nearest.text}` : ""),
    words: (group, shown) => (group.nearest ? `nearest ${shown}` : "no nearest token"),
  },
  { of: (group) => group.source, words: (group) => SOURCE_WORDS[group.source] },
  { of: (group) => group.appRoot, words: (_group, shown) => `in ${shown}` },
];
