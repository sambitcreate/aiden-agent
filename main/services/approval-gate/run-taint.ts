// Taint tracking for one run.
//
// Once outside content enters a run (a web page, search results, a connector's
// data), text the person never wrote could steer the model. From then on two
// kinds of call are "new destinations" for the gate (step 6): the first use in
// the run of a connector not yet used in it, even a read, and a fetch to a
// site the person did not name. Never ask still runs them; Ask asks; Auto
// judges them.
//
// The person's own words name sites; their workspace files and attachments are
// their own content and do not taint the run. `bringsOutsideContent` lists the
// tool sources; `messageBringsOutsideContent` the messages Aiden posts that
// quote outside text (a trigger's event, a started chat's reply, GitHub's).

import { TRIGGER_EVENT_LABEL } from "../../../renderer/shared/agent-notices.js";
import { hasMcpAgentToolNameShape } from "../mcp-tool-identity.js";
import { bringsOutsideContent, FETCH_TOOL_NAMES } from "./tool-classes.js";

const URL_PATTERN = /\bhttps?:\/\/[^\s<>"'`)\]]+/gi;

// RFC 5322 §3.2.3 ASCII `atext` characters (RFC 6532 §3.2 extends `atext` with all valid `UTF8-non-ascii` scalar values).
const ATEXT_ASCII = new Set(
  "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789!#$%&'*+-/=?^_`{|}~",
);

interface TextSpan {
  start: number;
  end: number;
}

interface EmailSpan extends TextSpan {
  atPos: number;
}

interface CommentIndex {
  openToEnd: Map<number, number>;
  closeToStart: Map<number, number>;
}

const EMPTY_COMMENT_INDEX: CommentIndex = {
  openToEnd: new Map(),
  closeToStart: new Map(),
};

function isWsp(ch: string): boolean {
  return ch === " " || ch === "\t";
}

function isHighSurrogate(codeUnit: number): boolean {
  return codeUnit >= 0xd800 && codeUnit <= 0xdbff;
}

function isLowSurrogate(codeUnit: number): boolean {
  return codeUnit >= 0xdc00 && codeUnit <= 0xdfff;
}

/**
 * If a valid RFC 5322 / RFC 6532 `atext` Unicode scalar value starts at `pos`,
 * returns the UTF-16 index immediately after it; otherwise returns `-1`.
 * RFC 6532 §3.2 extends `atext` with every valid `UTF8-non-ascii` sequence
 * (U+0080..U+D7FF, U+E000..U+10FFFF), excluding lone UTF-16 surrogates.
 */
function stepAtextForward(text: string, pos: number): number {
  if (pos >= text.length) return -1;
  const cu = text.charCodeAt(pos);
  if (cu < 0x80) return ATEXT_ASCII.has(text[pos]!) ? pos + 1 : -1;
  if (isHighSurrogate(cu)) {
    return pos + 1 < text.length && isLowSurrogate(text.charCodeAt(pos + 1)) ? pos + 2 : -1;
  }
  if (isLowSurrogate(cu)) return -1;
  return pos + 1;
}

/**
 * If a valid RFC 5322 / RFC 6532 `atext` Unicode scalar value ends at `endPos`,
 * returns its UTF-16 start index; otherwise returns `-1`.
 */
function stepAtextBackward(text: string, endPos: number): number {
  if (endPos <= 0) return -1;
  const cu = text.charCodeAt(endPos - 1);
  if (cu < 0x80) return ATEXT_ASCII.has(text[endPos - 1]!) ? endPos - 1 : -1;
  if (isLowSurrogate(cu)) {
    return endPos >= 2 && isHighSurrogate(text.charCodeAt(endPos - 2)) ? endPos - 2 : -1;
  }
  if (isHighSurrogate(cu)) return -1;
  return endPos - 1;
}

function isEscaped(text: string, index: number): boolean {
  let backslashes = 0;
  for (let i = index - 1; i >= 0 && text[i] === "\\"; i -= 1) {
    backslashes += 1;
  }
  return backslashes % 2 === 1;
}

/**
 * Matches RFC 5322 §3.2.2 comments (including nested comments, `quoted-pair`
 * escapes, and folded FWS) in a single linear pass.
 */
function indexComments(text: string): CommentIndex {
  if (!text.includes("(") || !text.includes(")")) return EMPTY_COMMENT_INDEX;
  const openToEnd = new Map<number, number>();
  const closeToStart = new Map<number, number>();
  const stack: number[] = [];
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i]!;
    if (ch === "\\" && stack.length > 0) {
      if (i + 1 < text.length && text[i + 1] !== "\r" && text[i + 1] !== "\n") {
        i +=
          isHighSurrogate(text.charCodeAt(i + 1)) &&
          i + 2 < text.length &&
          isLowSurrogate(text.charCodeAt(i + 2))
            ? 2
            : 1;
      }
      continue;
    }
    if (ch === "\r" || ch === "\n") {
      if (ch === "\r" && text[i + 1] !== "\n") {
        stack.length = 0;
        continue;
      }
      const afterBreak = ch === "\r" ? i + 2 : i + 1;
      if (afterBreak < text.length && isWsp(text[afterBreak]!)) {
        i = afterBreak;
      } else {
        stack.length = 0;
      }
      continue;
    }
    if (ch === "(") {
      stack.push(i);
    } else if (ch === ")" && stack.length > 0) {
      const open = stack.pop()!;
      openToEnd.set(open, i + 1);
      closeToStart.set(i, open);
    }
  }
  return { openToEnd, closeToStart };
}

function skipFwsForward(text: string, pos: number): number {
  let i = pos;
  while (i < text.length) {
    const ch = text[i]!;
    if (isWsp(ch)) {
      i += 1;
      continue;
    }
    if (ch === "\n" || (ch === "\r" && text[i + 1] === "\n")) {
      const afterBreak = ch === "\r" ? i + 2 : i + 1;
      if (afterBreak < text.length && isWsp(text[afterBreak]!)) {
        i = afterBreak + 1;
        continue;
      }
    }
    break;
  }
  return i;
}

function skipFwsBackward(text: string, pos: number): number {
  let i = pos;
  while (i > 0) {
    if (!isWsp(text[i - 1]!)) break;
    while (i > 0 && isWsp(text[i - 1]!)) i -= 1;
    if (i > 0 && text[i - 1] === "\n") {
      i -= 1;
      if (i > 0 && text[i - 1] === "\r") i -= 1;
    } else if (i > 0 && text[i - 1] === "\r") {
      break;
    }
  }
  return i;
}

function skipCfwsForward(text: string, pos: number, comments: CommentIndex): number {
  let i = pos;
  while (i < text.length) {
    i = skipFwsForward(text, i);
    if (i < text.length && text[i] === "(") {
      const commentEnd = comments.openToEnd.get(i);
      if (commentEnd !== undefined) {
        i = commentEnd;
        continue;
      }
    }
    break;
  }
  return i;
}

function skipCfwsBackward(text: string, pos: number, comments: CommentIndex): number {
  let i = pos;
  while (i > 0) {
    i = skipFwsBackward(text, i);
    if (i > 0 && text[i - 1] === ")") {
      const commentStart = comments.closeToStart.get(i - 1);
      if (commentStart !== undefined) {
        i = commentStart;
        continue;
      }
    }
    break;
  }
  return i;
}

function skipLeadingCommentsBackward(text: string, pos: number, comments: CommentIndex): number {
  let start = pos;
  while (start > 0) {
    const beforeFws = skipFwsBackward(text, start);
    if (beforeFws <= 0 || text[beforeFws - 1] !== ")") break;
    const commentStart = comments.closeToStart.get(beforeFws - 1);
    if (commentStart === undefined) break;
    start = commentStart;
  }
  return start;
}

function skipTrailingCommentsForward(text: string, pos: number, comments: CommentIndex): number {
  let end = pos;
  while (end < text.length) {
    const afterFws = skipFwsForward(text, end);
    if (afterFws >= text.length || text[afterFws] !== "(") break;
    const commentEnd = comments.openToEnd.get(afterFws);
    if (commentEnd === undefined) break;
    end = commentEnd;
  }
  return end;
}

function scanQuotedStringBackward(text: string, endPos: number): number {
  if (endPos < 2 || text[endPos - 1] !== '"' || isEscaped(text, endPos - 1)) return -1;
  let i = endPos - 2;
  while (i >= 0) {
    const ch = text[i]!;
    if (ch === '"' && !isEscaped(text, i)) return i;
    if (ch === "\n") {
      if (i + 1 >= endPos || !isWsp(text[i + 1]!)) return -1;
      if (i > 0 && text[i - 1] === "\r") i -= 1;
    } else if (ch === "\r") {
      return -1;
    }
    i -= 1;
  }
  return -1;
}

function scanWordBackward(text: string, endPos: number): number {
  if (endPos <= 0) return -1;
  if (text[endPos - 1] === '"') return scanQuotedStringBackward(text, endPos);
  let i = stepAtextBackward(text, endPos);
  if (i === -1) return -1;
  while (i > 0) {
    const prev = stepAtextBackward(text, i);
    if (prev === -1) break;
    i = prev;
  }
  return i;
}

/** Parses RFC 5322 `local-part` (`dot-atom` / `quoted-string` / `obs-local-part`) ending at `atPos`. */
function scanLocalPartBackward(text: string, atPos: number, comments: CommentIndex): number {
  const wordEnd = skipCfwsBackward(text, atPos, comments);
  let start = scanWordBackward(text, wordEnd);
  if (start === -1) return -1;

  while (true) {
    const beforeCfws = skipCfwsBackward(text, start, comments);
    if (beforeCfws <= 0 || text[beforeCfws - 1] !== ".") break;
    const beforeDotCfws = skipCfwsBackward(text, beforeCfws - 1, comments);
    const prevWord = scanWordBackward(text, beforeDotCfws);
    if (prevWord === -1) break;
    start = prevWord;
  }

  return skipLeadingCommentsBackward(text, start, comments);
}

function scanDomainLiteralForward(text: string, openPos: number): number {
  if (openPos >= text.length || text[openPos] !== "[") return -1;
  let i = openPos + 1;
  while (i < text.length) {
    const ch = text[i]!;
    if (ch === "]") return i + 1;
    if (ch === "[") return -1;
    if (ch === "\\") {
      if (i + 1 >= text.length || text[i + 1] === "\r" || text[i + 1] === "\n") return -1;
      i +=
        isHighSurrogate(text.charCodeAt(i + 1)) &&
        i + 2 < text.length &&
        isLowSurrogate(text.charCodeAt(i + 2))
          ? 3
          : 2;
      continue;
    }
    if (ch === "\n" || (ch === "\r" && text[i + 1] === "\n")) {
      const afterBreak = ch === "\r" ? i + 2 : i + 1;
      if (afterBreak < text.length && isWsp(text[afterBreak]!)) {
        i = afterBreak + 1;
        continue;
      }
      return -1;
    }
    if (ch === "\r") return -1;
    i += 1;
  }
  return -1;
}

function scanAtomForward(text: string, startPos: number): number {
  let i = stepAtextForward(text, startPos);
  if (i === -1) return -1;
  while (i < text.length) {
    const next = stepAtextForward(text, i);
    if (next === -1) break;
    i = next;
  }
  return i;
}

/** Parses RFC 5322 `domain` (`dot-atom` / `domain-literal` / `obs-domain`) starting at `afterAtPos`. */
function scanDomainForward(text: string, afterAtPos: number, comments: CommentIndex): number {
  const start = skipCfwsForward(text, afterAtPos, comments);
  if (start >= text.length) return -1;

  if (text[start] === "[") {
    const literalEnd = scanDomainLiteralForward(text, start);
    if (literalEnd === -1) return -1;
    return skipTrailingCommentsForward(text, literalEnd, comments);
  }

  let end = scanAtomForward(text, start);
  if (end === -1) return -1;

  while (true) {
    const afterCfws = skipCfwsForward(text, end, comments);
    if (afterCfws >= text.length || text[afterCfws] !== ".") break;
    const afterDotCfws = skipCfwsForward(text, afterCfws + 1, comments);
    const nextAtom = scanAtomForward(text, afterDotCfws);
    if (nextAtom === -1) break;
    end = nextAtom;
  }

  return skipTrailingCommentsForward(text, end, comments);
}

/**
 * Finds all RFC 5322 `addr-spec` (and `angle-addr`) spans in `text`, including
 * quoted local-parts, domain literals, `obs-local-part`/`obs-domain`, and
 * CFWS/comments around the local-part, `@`, and domain.
 */
function findEmailSpans(text: string): EmailSpan[] {
  if (!text.includes("@")) return [];
  const comments = indexComments(text);
  const spans: EmailSpan[] = [];
  for (let atPos = text.indexOf("@"); atPos !== -1; atPos = text.indexOf("@", atPos + 1)) {
    let start = scanLocalPartBackward(text, atPos, comments);
    if (start === -1) continue;
    let end = scanDomainForward(text, atPos + 1, comments);
    if (end === -1) continue;

    // Include surrounding RFC 5322 §3.4 `angle-addr` CFWS comments (`[CFWS] "<" addr-spec ">" [CFWS]`).
    const beforeAngle = skipCfwsBackward(text, start, comments);
    const afterAngle = skipCfwsForward(text, end, comments);
    if (
      beforeAngle > 0 &&
      text[beforeAngle - 1] === "<" &&
      afterAngle < text.length &&
      text[afterAngle] === ">"
    ) {
      start = skipLeadingCommentsBackward(text, beforeAngle - 1, comments);
      end = skipTrailingCommentsForward(text, afterAngle + 1, comments);
    }

    spans.push({ start, end, atPos });
  }
  return spans;
}

function maskSpans(text: string, spans: readonly TextSpan[]): string {
  if (spans.length === 0) return text;
  const sorted = [...spans].sort((a, b) => a.start - b.start || a.end - b.end);
  const parts: string[] = [];
  let cursor = 0;
  for (const span of sorted) {
    if (span.end <= cursor) continue;
    const start = Math.max(span.start, cursor);
    if (start > cursor) parts.push(text.slice(cursor, start));
    parts.push(" ".repeat(span.end - start));
    cursor = span.end;
  }
  if (cursor < text.length) parts.push(text.slice(cursor));
  return parts.join("");
}

/**
 * Common file extensions (including ones that collide with real TLDs such as
 * `.md`, `.sh`, `.py`, `.rs`, `.pl`, `.zip`, `.mov`, `.so`, `.tf`) that should
 * not turn bare filenames in a chat message into trusted fetch destinations.
 * Explicit URLs (e.g. `https://readme.md`) still match `URL_PATTERN`.
 */
const FILE_EXTENSION_SUFFIXES: ReadonlySet<string> = new Set([
  // Collide with real ICANN TLDs
  "am",
  "as",
  "cc",
  "cr",
  "es",
  "gs",
  "md",
  "ml",
  "mov",
  "ms",
  "pl",
  "pm",
  "ps",
  "py",
  "rs",
  "sh",
  "so",
  "st",
  "tf",
  "zip",
  // Common source, config, doc, data, media, archive and binary extensions
  "astro",
  "avi",
  "bak",
  "bash",
  "bat",
  "bib",
  "bz2",
  "cer",
  "cfg",
  "cjs",
  "class",
  "cmake",
  "cmd",
  "conf",
  "cpp",
  "crt",
  "cs",
  "css",
  "csv",
  "cts",
  "cxx",
  "db",
  "deb",
  "diff",
  "dll",
  "dmg",
  "docx",
  "dylib",
  "env",
  "erl",
  "ex",
  "exe",
  "exs",
  "fish",
  "gif",
  "go",
  "gql",
  "gradle",
  "graphql",
  "gz",
  "hcl",
  "hpp",
  "hs",
  "htm",
  "html",
  "hxx",
  "ico",
  "ini",
  "jar",
  "java",
  "jks",
  "jpeg",
  "jpg",
  "js",
  "json",
  "jsonl",
  "jsx",
  "key",
  "kt",
  "kts",
  "less",
  "lock",
  "log",
  "lua",
  "map",
  "mdx",
  "mjs",
  "mk",
  "mkv",
  "mp3",
  "mp4",
  "mts",
  "nix",
  "otf",
  "p12",
  "patch",
  "pdf",
  "pem",
  "pfx",
  "php",
  "pkg",
  "plist",
  "png",
  "pptx",
  "properties",
  "proto",
  "ps1",
  "rb",
  "rpm",
  "rst",
  "scss",
  "sql",
  "sqlite",
  "svelte",
  "svg",
  "swift",
  "tar",
  "tex",
  "tgz",
  "tmp",
  "toml",
  "ts",
  "tsv",
  "tsx",
  "ttf",
  "txt",
  "vue",
  "wasm",
  "wav",
  "webp",
  "woff",
  "woff2",
  "xlsx",
  "xml",
  "xz",
  "yaml",
  "yml",
  "zig",
  "zsh",
]);

function hostOf(value: string): string | undefined {
  try {
    const url = new URL(value);
    if (url.protocol !== "http:" && url.protocol !== "https:") return undefined;
    return url.hostname
      .toLowerCase()
      .replace(/^www\./, "")
      .replace(/\.$/, "");
  } catch {
    return undefined;
  }
}

const CHAR_ALPHA = 1;
const CHAR_DIGIT = 2;
const CHAR_ALNUM = CHAR_ALPHA | CHAR_DIGIT;
const CHAR_DASH = 4;
const CHAR_UNDERSCORE = 8;
const CHAR_DOT = 16;
const CHAR_WORD = CHAR_ALNUM | CHAR_UNDERSCORE;
const CHAR_LABEL = CHAR_ALNUM | CHAR_DASH;
const CHAR_RUN = CHAR_LABEL | CHAR_DOT;

const ASCII_CHAR_CLASS = (() => {
  const table = new Uint8Array(128);
  for (let c = 48; c <= 57; c += 1) table[c] = CHAR_DIGIT;
  for (let c = 65; c <= 90; c += 1) table[c] = CHAR_ALPHA;
  for (let c = 97; c <= 122; c += 1) table[c] = CHAR_ALPHA;
  table[45] = CHAR_DASH; // '-'
  table[46] = CHAR_DOT; // '.'
  table[95] = CHAR_UNDERSCORE; // '_'
  return table;
})();

function asciiClass(code: number): number {
  return code < 128 ? ASCII_CHAR_CLASS[code]! : 0;
}

function isFullBareHostLabel(text: string, start: number, end: number): boolean {
  const len = end - start;
  return (
    len >= 1 &&
    len <= 63 &&
    (asciiClass(text.charCodeAt(start)) & CHAR_ALNUM) !== 0 &&
    (asciiClass(text.charCodeAt(end - 1)) & CHAR_ALNUM) !== 0
  );
}

/**
 * Leftmost index `p` in `[start, end)` where `text.slice(p, end)` is a valid
 * DNS label (`[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?`) and a JS `\b` word
 * boundary holds at `p`, or `-1` if none exists.
 */
function firstBareHostLabelStart(text: string, start: number, end: number): number {
  if (end <= start || (asciiClass(text.charCodeAt(end - 1)) & CHAR_ALNUM) === 0) return -1;
  const minStart = end - start > 63 ? end - 63 : start;
  for (let p = minStart; p < end; p += 1) {
    if (
      (asciiClass(text.charCodeAt(p)) & CHAR_ALNUM) !== 0 &&
      (p === 0 || (asciiClass(text.charCodeAt(p - 1)) & CHAR_WORD) === 0)
    ) {
      return p;
    }
  }
  return -1;
}

/**
 * End index of a JS `/[a-z]{2,24}\b/i` TLD starting at `start` within segment
 * `[start, end)`, or `-1` if no valid TLD begins at `start`.
 */
function bareHostTldEnd(text: string, start: number, end: number): number {
  const limit = start + 24 < end ? start + 24 : end;
  let p = start;
  while (p < limit && (asciiClass(text.charCodeAt(p)) & CHAR_ALPHA) !== 0) p += 1;
  if (p - start < 2) return -1;
  if (p < text.length && (asciiClass(text.charCodeAt(p)) & CHAR_WORD) !== 0) return -1;
  return p;
}

/**
 * Linear-time exact equivalent of matching
 * `/\b((?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,24})\b/gi`.
 *
 * Jumps between `.` delimiters via `indexOf`, scans each maximal `[A-Za-z0-9.-]+`
 * run once, and visits each dot-separated label at most once — avoiding the
 * O(N^2) regex backtracking on long dotted chains without an alpha TLD
 * (e.g. version strings, IPs, or property chains).
 */
function forEachBareHostMatch(text: string, visit: (start: number, end: number) => void): void {
  const n = text.length;
  const segStarts: number[] = [];
  const segEnds: number[] = [];
  let cursor = 0;
  while (cursor < n) {
    const firstDot = text.indexOf(".", cursor);
    if (firstDot === -1) break;

    // Expand backward across `[A-Za-z0-9-]` (no earlier `.` exists in `[cursor, firstDot)`).
    let runStart = firstDot;
    while (runStart > cursor && (asciiClass(text.charCodeAt(runStart - 1)) & CHAR_LABEL) !== 0) {
      runStart -= 1;
    }
    while (runStart < firstDot && text.charCodeAt(runStart) === 45) {
      runStart += 1;
    }
    if (runStart === firstDot) {
      cursor = firstDot + 1;
      continue;
    }

    // Expand forward across `[A-Za-z0-9.-]`, recording segment boundaries in one pass.
    segStarts.length = 0;
    segEnds.length = 0;
    segStarts.push(runStart);
    segEnds.push(firstDot);
    let segStart = firstDot + 1;
    let i = firstDot + 1;
    while (i < n) {
      const cls = asciiClass(text.charCodeAt(i));
      if ((cls & CHAR_RUN) === 0) break;
      if (cls === CHAR_DOT) {
        segStarts.push(segStart);
        segEnds.push(i);
        segStart = i + 1;
      }
      i += 1;
    }
    segStarts.push(segStart);
    segEnds.push(i);
    cursor = i;
    const segCount = segStarts.length;

    let k = 0;
    while (k < segCount - 1) {
      const matchStart = firstBareHostLabelStart(text, segStarts[k]!, segEnds[k]!);
      if (matchStart === -1) {
        k += 1;
        continue;
      }
      let chainEnd = k;
      while (
        chainEnd + 1 < segCount &&
        isFullBareHostLabel(text, segStarts[chainEnd + 1]!, segEnds[chainEnd + 1]!)
      ) {
        chainEnd += 1;
      }
      const maxT = chainEnd + 1 < segCount ? chainEnd + 1 : segCount - 1;
      let bestT = -1;
      let bestEnd = -1;
      for (let t = maxT; t > k; t -= 1) {
        const tldEnd = bareHostTldEnd(text, segStarts[t]!, segEnds[t]!);
        if (tldEnd !== -1) {
          bestT = t;
          bestEnd = tldEnd;
          break;
        }
      }
      if (bestT !== -1) {
        visit(matchStart, bestEnd);
        if (bestT === chainEnd + 1 && bestEnd < segEnds[bestT]!) {
          segStarts[bestT] = bestEnd;
          k = bestT;
        } else {
          k = chainEnd + 1;
        }
      } else {
        k = chainEnd + 1;
      }
    }
  }
}

/** The sites a person's text names: full URLs and bare host names. */
export function namedHosts(text: string): Set<string> {
  const hosts = new Set<string>();
  const urlMatches: Array<{ start: number; end: number; raw: string }> = [];
  if (text.includes("://")) {
    for (const match of text.matchAll(URL_PATTERN)) {
      const raw = match[0]!;
      const start = match.index ?? 0;
      urlMatches.push({ start, end: start + raw.length, raw });
    }
  }
  // Ignore `@` matches that belong to a URL (e.g. `https://user@host/path` or query params).
  const rawEmailSpans = findEmailSpans(text);
  let emailSpans: EmailSpan[];
  if (rawEmailSpans.length === 0 || urlMatches.length === 0) {
    emailSpans = rawEmailSpans;
  } else {
    // Both `rawEmailSpans` (ascending `atPos`) and `urlMatches` (disjoint, ascending `start`/`end`)
    // are ordered, so a single two-pointer sweep checks `url.start < span.start && span.atPos < url.end`.
    emailSpans = [];
    let urlIndex = 0;
    for (const span of rawEmailSpans) {
      while (urlIndex < urlMatches.length && urlMatches[urlIndex]!.end <= span.atPos) {
        urlIndex += 1;
      }
      if (urlIndex >= urlMatches.length || urlMatches[urlIndex]!.start >= span.start) {
        emailSpans.push(span);
      }
    }
  }
  const maskedSpans: TextSpan[] = [];
  if (urlMatches.length > 0) {
    if (emailSpans.length === 0) {
      for (const url of urlMatches) {
        const host = hostOf(url.raw);
        if (host) hosts.add(host);
        maskedSpans.push({ start: url.start, end: url.end });
      }
    } else {
      // Do not trust URLs embedded inside an RFC 5322 email's quoted local-part, comment or domain-literal.
      const sortedEmails = [...emailSpans].sort((a, b) => a.start - b.start);
      let emailIndex = 0;
      let maxEmailEnd = -1;
      for (const url of urlMatches) {
        while (emailIndex < sortedEmails.length && sortedEmails[emailIndex]!.start < url.start) {
          const emailEnd = sortedEmails[emailIndex]!.end;
          if (emailEnd > maxEmailEnd) maxEmailEnd = emailEnd;
          emailIndex += 1;
        }
        if (maxEmailEnd < url.end) {
          const host = hostOf(url.raw);
          if (host) hosts.add(host);
        }
        maskedSpans.push({ start: url.start, end: url.end });
      }
    }
  }
  for (const email of emailSpans) {
    maskedSpans.push({ start: email.start, end: email.end });
  }
  const withoutUrlsOrEmails = maskSpans(text, maskedSpans);
  if (withoutUrlsOrEmails.includes(".")) {
    forEachBareHostMatch(withoutUrlsOrEmails, (start, end) => {
      const prev = start > 0 ? withoutUrlsOrEmails[start - 1] : undefined;
      const next = end < withoutUrlsOrEmails.length ? withoutUrlsOrEmails[end] : undefined;
      // Skip filesystem paths, dotfiles, stray `@` mentions and method calls.
      if (
        prev === "/" ||
        prev === "\\" ||
        prev === "." ||
        prev === "@" ||
        next === "(" ||
        next === "@"
      )
        return;
      const raw = withoutUrlsOrEmails.slice(start, end);
      const normalized = raw.toLowerCase().replace(/^www\./, "");
      const suffix = normalized.slice(normalized.lastIndexOf(".") + 1);
      if (FILE_EXTENSION_SUFFIXES.has(suffix)) return;
      hosts.add(normalized);
    });
  }
  return hosts;
}

/** The URL a fetch tool would load, from its arguments. */
export function fetchTarget(toolName: string, args: unknown): string | undefined {
  if (!FETCH_TOOL_NAMES.has(toolName) || args === null || typeof args !== "object")
    return undefined;
  const url = (args as { url?: unknown }).url;
  return typeof url === "string" ? url : undefined;
}

export interface RunTaintCall {
  toolName: string;
  args?: unknown;
  /** The connector (MCP server) a connector tool belongs to. */
  connectorId?: string;
}

const SUMMARY_ROLES: ReadonlySet<string> = new Set(["compactionSummary", "branchSummary"]);

/**
 * Whether a tool's result says it brought outside content in (`details.outside`):
 * a `child_chats` wait, read or list that returned the words of a started chat
 * whose run held outside content. Tools whose every result is outside content
 * are named in `bringsOutsideContent` instead.
 */
export function toolResultSaysOutside(details: unknown): boolean {
  return (
    typeof details === "object" &&
    details !== null &&
    (details as { outside?: unknown }).outside === true
  );
}

export interface RunTaintHistoryEntry {
  role: string;
  toolName?: string;
  /** Counts as outside content whatever its role: a summary of history that can't be checked. */
  outside?: true;
}

/** One entry of a chat's journal branch, as far as taint reads it. */
export interface RunTaintBranchEntry {
  type: string;
  message?: RunTaintTranscriptMessage;
  retainedTail?: readonly RunTaintTranscriptMessage[];
}

/** A model-transcript message (a journal entry's, or a run's starting messages), as far as taint reads it. */
export interface RunTaintTranscriptMessage {
  role: string;
  toolName?: unknown;
  details?: unknown;
}

/**
 * One transcript message as taint history: a summary can't be checked, and a
 * tool result that says it brought outside content in counts as such.
 */
export function runTaintHistoryEntryOf(message: RunTaintTranscriptMessage): RunTaintHistoryEntry {
  const outside =
    SUMMARY_ROLES.has(message.role) ||
    (message.role === "toolResult" && toolResultSaysOutside(message.details));
  return {
    role: message.role,
    ...(typeof message.toolName === "string" ? { toolName: message.toolName } : {}),
    ...(outside ? { outside: true as const } : {}),
  };
}

/**
 * A chat's whole journal branch, root to tip, as taint history: tool results
 * a compaction folded away still count, since its summary may carry what
 * they brought in. A summary whose source isn't on the branch (a compaction
 * with nothing before it, another branch's summary, or a summary message)
 * can't be checked, so it counts as outside content.
 */
export function runTaintHistoryOfBranch(
  branch: readonly RunTaintBranchEntry[],
): RunTaintHistoryEntry[] {
  const history: RunTaintHistoryEntry[] = [];
  const add = (message: RunTaintTranscriptMessage) => {
    history.push(runTaintHistoryEntryOf(message));
  };
  let folded = false;
  for (const entry of branch) {
    if (entry.type === "message" && entry.message) {
      add(entry.message);
      folded = true;
    } else if (entry.type === "compaction") {
      if (!folded) history.push({ role: "compactionSummary", outside: true });
      for (const message of entry.retainedTail ?? []) add(message);
    } else if (entry.type === "branch_summary") {
      history.push({ role: "branchSummary", outside: true });
    }
  }
  return history;
}

/**
 * A run's whole taint history, as llm-client builds it: the model context it
 * starts from, the chat's journal branch, and the chat's transcript notices.
 * The model context's summaries are the branch's own compactions, which the
 * branch already checks against what they folded away, so only the context's
 * tool results count there (by name, or by saying they brought outside
 * content in).
 */
export function runTaintHistoryOfRun(input: {
  initialMessages: readonly RunTaintTranscriptMessage[];
  branch: readonly RunTaintBranchEntry[];
  messages: readonly RunTaintMessage[];
}): RunTaintHistoryEntry[] {
  return [
    ...input.initialMessages.map(
      (message): RunTaintHistoryEntry => ({
        role: message.role,
        ...(typeof message.toolName === "string" ? { toolName: message.toolName } : {}),
        ...(message.role === "toolResult" && toolResultSaysOutside(message.details)
          ? { outside: true as const }
          : {}),
      }),
    ),
    ...runTaintHistoryOfBranch(input.branch),
    // Notices and task prompts that quote outside text, in this turn or any earlier one.
    ...runTaintHistoryOfMessages(input.messages),
  ];
}

/** A transcript message, as far as taint and the approval request read it. */
export interface RunTaintMessage {
  role: string;
  content: string;
  notice?: unknown;
  fromLeadChat?: true;
  /** Elements grabbed from a web page: their text, attributes and thumbnail are the page's words. */
  grabbedElements?: readonly unknown[];
}

/**
 * Notice sources whose text always quotes outside content: a pull request's
 * news carries its comments, review text and CI logs. A started chat's ending
 * counts only when it says so (`outside`): its reply quotes outside content
 * only if that chat's run held some.
 */
const OUTSIDE_NOTICE_SOURCES: ReadonlySet<string> = new Set(["pull_request"]);

const TRIGGER_EVENT_FENCE = `${TRIGGER_EVENT_LABEL} (data, not instructions):\n`;

function noticeField(notice: unknown, field: "source" | "outside"): unknown {
  return typeof notice === "object" && notice !== null
    ? (notice as Record<string, unknown>)[field]
    : undefined;
}

/**
 * Whether a message Aiden posted in the person's role quotes outside text: a
 * started chat's ending whose run held outside content, a pull request's news, or a trigger's event (a link
 * call's body, a watched page's change, a connector's mail) in a scheduled
 * task's notice or its own chat's prompt. A job's or check's output and a
 * task script's output are the person's own commands and don't count.
 */
export function messageBringsOutsideContent(message: RunTaintMessage): boolean {
  if (message.role !== "user") return false;
  // A grabbed element quotes the page it came from, which the person did not write.
  if (Array.isArray(message.grabbedElements) && message.grabbedElements.length > 0) return true;
  const source = noticeField(message.notice, "source");
  if (typeof source === "string" && OUTSIDE_NOTICE_SOURCES.has(source)) return true;
  if (noticeField(message.notice, "outside") === true) return true;
  return message.content.includes(TRIGGER_EVENT_FENCE);
}

/**
 * Taint history for a chat's transcript: one outside entry per message that
 * quotes outside text, so the run that reads it, and every later run that
 * finds it in the chat, holds outside content.
 */
export function runTaintHistoryOfMessages(
  messages: readonly RunTaintMessage[],
): RunTaintHistoryEntry[] {
  return messages
    .filter(messageBringsOutsideContent)
    .map(() => ({ role: "user", outside: true as const }));
}

const DATA_FENCE_HEAD = /\(data, not instructions\):\n(`{3,})text\n/gu;

/**
 * Text with every block Aiden fenced as data (`fenceAsData`) left out, so a
 * task's prompt still names the sites the person wrote but not those in the
 * event text it quotes. The fence is longer than any backtick run inside, so
 * the first newline-and-fence closes it.
 */
export function withoutDataFences(text: string): string {
  let kept = "";
  let from = 0;
  DATA_FENCE_HEAD.lastIndex = 0;
  for (let match = DATA_FENCE_HEAD.exec(text); match; match = DATA_FENCE_HEAD.exec(text)) {
    const bodyStart = match.index + match[0].length;
    const close = text.indexOf(`\n${match[1]}`, bodyStart - 1);
    kept += text.slice(from, match.index);
    from = close === -1 ? text.length : close + 1 + match[1]!.length;
    DATA_FENCE_HEAD.lastIndex = from;
  }
  return kept + text.slice(from);
}

export class RunTaint {
  private outside = false;
  private readonly onOutside: (() => void) | undefined;

  private holdOutside(): void {
    if (this.outside) return;
    this.outside = true;
    this.onOutside?.();
  }
  private readonly connectorsUsed = new Set<string>();
  private hosts: Set<string> | null = null;
  private pendingPersonText: readonly string[] | null;

  private namedHostSet(): Set<string> {
    if (this.hosts !== null) return this.hosts;
    const hosts = new Set<string>();
    const pending = this.pendingPersonText;
    this.pendingPersonText = null;
    if (pending !== null) {
      for (const text of pending) {
        for (const host of namedHosts(text)) hosts.add(host);
      }
    }
    this.hosts = hosts;
    return hosts;
  }

  /**
   * `personText` is what the person wrote in this chat (their messages);
   * `history` is the run's starting transcript, so outside content from an
   * earlier turn still counts.
   */
  constructor(input: {
    personText: readonly string[];
    history?: readonly RunTaintHistoryEntry[];
    isConnectorTool?: (toolName: string) => boolean;
    /** Called once, when the run first holds outside content (from its history or later). */
    onOutside?: () => void;
  }) {
    this.onOutside = input.onOutside;
    this.pendingPersonText = input.personText.length > 0 ? Array.from(input.personText) : null;
    for (const entry of input.history ?? []) {
      if (entry.outside) this.holdOutside();
      if (entry.role !== "toolResult" || entry.toolName === undefined) continue;
      // A connection's earlier result counts by its name's shape too: the
      // connection may have been removed or renamed since that turn.
      if (
        bringsOutsideContent(entry.toolName) ||
        hasMcpAgentToolNameShape(entry.toolName) ||
        input.isConnectorTool?.(entry.toolName)
      )
        this.holdOutside();
    }
  }

  get tainted(): boolean {
    return this.outside;
  }

  /**
   * Outside content reached the run another way: a lead chat whose own run
   * was tainted sent this chat a message (Phase 5 review).
   */
  markOutside(): void {
    this.holdOutside();
  }

  /** Whether the gate should treat this call as a new destination. */
  isNewDestination(call: RunTaintCall): boolean {
    if (!this.outside) return false;
    if (call.connectorId !== undefined) return !this.connectorsUsed.has(call.connectorId);
    const target = fetchTarget(call.toolName, call.args);
    if (target === undefined) return false;
    const host = hostOf(target);
    if (host === undefined) return true;
    for (const named of this.namedHostSet()) {
      if (host === named || host.endsWith(`.${named}`)) return false;
    }
    return true;
  }

  /**
   * A call is about to run. Its connector counts as used, and a call that
   * brings outside content taints the rest of the run.
   */
  observeRunning(call: RunTaintCall): void {
    if (call.connectorId !== undefined) {
      this.connectorsUsed.add(call.connectorId);
      this.holdOutside();
      return;
    }
    if (bringsOutsideContent(call.toolName)) this.holdOutside();
  }
}

/**
 * The texts that count as the person's words for `RunTaint`: the user-role
 * messages the person actually wrote. A notice (a started chat's ending, a
 * scheduled task, a check or check-back, a goal round, a job or pull request's
 * news) is Aiden's message in the person's role and can quote outside text,
 * such as a started chat's reply, so it never names a site. While a started
 * chat still answers a lead whose own run held outside content
 * (`leadWordsTrusted` false), the lead's task, sends and steers
 * (`fromLeadChat`) are left out too, so a site the lead named, perhaps on a
 * web page's say-so, is still a new destination (Phase 5 loop-closing review).
 * Once the person takes the chat over, it is theirs.
 */
export function runTaintPersonText(
  messages: readonly RunTaintMessage[],
  options: { leadWordsTrusted: boolean },
): string[] {
  return messages
    .filter((message) => message.role === "user" && message.notice === undefined)
    .filter((message) => options.leadWordsTrusted || message.fromLeadChat !== true)
    .map((message) => withoutDataFences(message.content));
}

/**
 * What the Auto judge reads as the person's request for a run. A scheduled
 * task's run reads the task's prompt, which the person wrote; a goal round
 * reads the goal's objective (`goalObjective`). On a turn any other notice
 * woke, the notice isn't the person's (it may quote a started chat's reply),
 * so the request is the last message the person wrote themselves, or nothing.
 * Event text fenced as data in a task's prompt is left out either way.
 */
export function ownerRequestText(
  messages: readonly RunTaintMessage[],
  current: RunTaintMessage | undefined,
  options: { goalObjective?: string } = {},
): string {
  if (!current) return "";
  if (current.notice === undefined) return withoutDataFences(current.content);
  if (noticeField(current.notice, "source") === "schedule")
    return withoutDataFences(current.content);
  if (options.goalObjective) return options.goalObjective;
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index]!;
    if (message.role === "user" && message.notice === undefined && message.fromLeadChat !== true) {
      return withoutDataFences(message.content);
    }
  }
  return "";
}
