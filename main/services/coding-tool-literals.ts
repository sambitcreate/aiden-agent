/**
 * Finds text every match of a search pattern must contain, so grep can skip a
 * file by scanning its bytes instead of decoding and matching every line.
 *
 * The result must never exclude a real match, in either dialect grep accepts
 * (JavaScript without flags, and RE2). Anything unclear returns `null`, which
 * means "test every line".
 */

const MAX_LITERALS = 64;
/** Escapes that mean the same in both dialects and never stand for visible text. */
const NON_LITERAL_ESCAPES = new Set("dDwWsSbBnrtvf");
const GROUP_PREFIX = /\(\?(?::|P?<[A-Za-z_$][\w$]*>)/y;
const LOOKAROUND_PREFIX = /\(\?<?[=!]/y;
const COUNTED_REPEAT = /\{[\d,]*\}/y;
const CHARACTER_CLASS = /\[\^?(?:[^\]\\]|\\.)+\]/y;

class UnsupportedPattern extends Error {}

/** One of these strings appears in every matching line, or `null` when that cannot be promised. */
export function requiredLiterals(pattern: string): string[] | null {
  let at = 0;

  const take = (expression: RegExp): string | undefined => {
    expression.lastIndex = at;
    const match = expression.exec(pattern)?.[0];
    if (match !== undefined) at += match.length;
    return match;
  };

  const alternatives = (nested: boolean): string[] | null => {
    let union: Set<string> | null = new Set();
    for (;;) {
      const literals = sequence();
      if (!literals) union = null;
      else if (union) for (const literal of literals) union.add(literal);
      if (pattern[at] !== "|") break;
      at++;
    }
    if (nested) {
      if (pattern[at] !== ")") throw new UnsupportedPattern();
      at++;
    } else if (at < pattern.length) {
      throw new UnsupportedPattern();
    }
    return union && union.size <= MAX_LITERALS ? [...union] : null;
  };

  /** Everything up to the next `|`, `)` or the end; keeps its most selective requirement. */
  const sequence = (): string[] | null => {
    let best: string[] | null = null;
    let run = "";
    const shortest = (literals: string[]) => Math.min(...literals.map((item) => item.length));
    const offer = (literals: string[] | null) => {
      if (literals?.length && (!best || shortest(literals) > shortest(best))) best = literals;
    };
    const endRun = () => {
      if (run) offer([run]);
      run = "";
    };
    while (at < pattern.length) {
      const character = pattern[at]!;
      if (character === "|" || character === ")") break;
      if (character === "(") {
        endRun();
        const lookaround = take(LOOKAROUND_PREFIX) !== undefined;
        if (!lookaround && take(GROUP_PREFIX) === undefined) {
          if (pattern[at + 1] === "?") throw new UnsupportedPattern();
          at++;
        }
        const inner = alternatives(true);
        // A lookaround may be negated, and `*`, `?` or `{` may allow no repetition.
        if (!lookaround && !"*?{".includes(pattern[at] ?? " ")) offer(inner);
      } else if (character === "[") {
        endRun();
        const group = take(CHARACTER_CLASS);
        // `[]`, `[^]` and `[[:name:]]` read differently in the two dialects.
        if (!group || group === "[^]" || group.includes("[:")) throw new UnsupportedPattern();
      } else if (character === "*" || character === "?" || take(COUNTED_REPEAT) !== undefined) {
        // The repeated character may be absent.
        if (character !== "{") at++;
        run = run.slice(0, -1);
        endRun();
      } else if (character === "+" || character === "." || character === "^" || character === "$") {
        at++;
        endRun();
      } else if (character === "\\") {
        const escaped = pattern[at + 1];
        if (escaped === undefined) throw new UnsupportedPattern();
        if (NON_LITERAL_ESCAPES.has(escaped)) endRun();
        else if (/[!-/:-@[-`{-~ ]/.test(escaped)) run += escaped;
        else throw new UnsupportedPattern();
        at += 2;
      } else {
        // Half a surrogate pair, U+FFFD and control characters do not survive a
        // byte-for-byte comparison with undecoded text.
        if (/[\u0020-\u007e\u00a0-\ud7ff\ue000-\ufffc]/.test(character)) run += character;
        else endRun();
        at++;
      }
    }
    endRun();
    return best;
  };

  try {
    return alternatives(false);
  } catch (error) {
    if (error instanceof UnsupportedPattern) return null;
    throw error;
  }
}

/** Tests undecoded file bytes for the literals a pattern requires. */
export function literalPrefilter(pattern: string): (bytes: Buffer) => boolean {
  const literals = requiredLiterals(pattern)?.map((literal) => Buffer.from(literal, "utf8"));
  if (!literals) return () => true;
  return (bytes) => literals.some((literal) => bytes.includes(literal));
}
