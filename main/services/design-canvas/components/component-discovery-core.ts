// JSX-safe O(n) static top-level-export scanner for `*.canvas.{tsx,jsx}` files
// (design mode v2 Phase 6a, S391, S392, S405, B1).
//
// Zero code execution. Tracks lexical state across code, comments, strings,
// templates, regex literals, and JSX tags/text so apostrophes, quotes,
// backticks, and `http://` inside JSX text never drop exports. Unclosed or
// malformed files answer `{ status: "unreadable" }` instead of dropping cards.

import {
  COMPONENT_FRAME_LIMITS,
  isComponentExportName,
} from "../../../../renderer/shared/design-canvas/component-frame.js";
import { pageText } from "../../../../renderer/shared/design-canvas/page-text.js";

export const COMPONENT_DISCOVERY_LIMITS = {
  maxDepth: 10,
  maxEntries: 2000,
  maxFiles: 100,
  maxFileBytes: 256 * 1024,
  maxExportsPerFile: 40,
  maxTotalCards: 500,
  maxSetupBytes: 512 * 1024,
  cacheTtlMs: 5000,
  titleChars: 120,
} as const;

export const COMPONENT_DISCOVERY_SKIP_DIRS: ReadonlySet<string> = new Set([
  "node_modules",
  "dist",
  "build",
  "out",
  "coverage",
  "storybook-static",
]);

export const CANVAS_SETUP_CANDIDATES = [
  ".aiden/canvas/setup.tsx",
  ".aiden/canvas/setup.ts",
  ".aiden/canvas/setup.jsx",
  ".aiden/canvas/setup.js",
] as const;

export type CanvasCardMeta = {
  width?: number;
  height?: number;
  title?: string;
};

export type ScannedCanvasCard = {
  exportName: string;
  width?: number;
  height?: number;
  title?: string;
};

export type ScanCanvasFileResult =
  | { status: "ok"; meta?: CanvasCardMeta; cards: ScannedCanvasCard[] }
  | { status: "unreadable" };

type Token = {
  kind: "ident" | "string" | "number" | "punct" | "newline";
  value: string;
  start: number;
  end: number;
};

const EXPR_PREFIX_KEYWORDS: ReadonlySet<string> = new Set([
  "return",
  "yield",
  "await",
  "throw",
  "case",
  "typeof",
  "void",
  "delete",
  "in",
  "instanceof",
  "of",
  "new",
  "else",
  "do",
  "default",
  "export",
]);

function isIdentStart(code: number): boolean {
  return (
    (code >= 65 && code <= 90) ||
    (code >= 97 && code <= 122) ||
    code === 95 ||
    code === 36 ||
    code > 127
  );
}

function isIdentPart(code: number): boolean {
  return isIdentStart(code) || (code >= 48 && code <= 57);
}

function isWhitespace(code: number): boolean {
  return code === 32 || code === 9 || code === 11 || code === 12 || code === 13 || code === 10;
}

type PrevKind =
  | "start"
  | "op"
  | "punct-open"
  | "ident"
  | "literal"
  | "punct-close"
  | "keyword-expr";

const MAX_LEXER_STACK_DEPTH = 256;

type StackFrame =
  | {
      kind: "code";
      braces: number;
      parens: number;
      brackets: number;
      stopOnBrace?: boolean;
      prev: PrevKind;
    }
  | { kind: "template" }
  | { kind: "jsx-text"; tagDepth: number }
  | {
      kind: "jsx-tag";
      mode: "code-entry" | "jsx-child";
      angleDepth: number;
      sawGenericMarker: boolean;
    };

/**
 * Tokenizes ONLY top-level code (root frame with braces=0, parens=0, brackets=0)
 * while skipping nested bodies, strings, templates, regexes, comments, and JSX
 * in one strictly linear O(n) iterative pass (no recursion, bounded stack depth).
 * Returns `null` on unclosed strings/comments/templates, excessive nesting, or
 * unbalanced delimiters.
 */
function tokenizeTopLevel(source: string, metrics?: { steps: number }): Token[] | null {
  const len = source.length;
  const tokens: Token[] = [];
  const stack: StackFrame[] = [{ kind: "code", braces: 0, parens: 0, brackets: 0, prev: "start" }];
  let i = 0;

  const isAtTopLevel = (): boolean => {
    if (stack.length !== 1) return false;
    const f = stack[0]!;
    return f.kind === "code" && f.braces === 0 && f.parens === 0 && f.brackets === 0;
  };

  const pushFrame = (frame: StackFrame): boolean => {
    if (stack.length >= MAX_LEXER_STACK_DEPTH) return false;
    stack.push(frame);
    return true;
  };

  /** Consumes a quoted JS string starting at `start` (at `quote`). Returns new index or -1 if unclosed. */
  const skipString = (start: number, quote: number): number => {
    let p = start + 1;
    while (p < len) {
      const c = source.charCodeAt(p);
      if (c === 92) {
        p += 2;
        continue;
      }
      if (c === quote) return p + 1;
      if (c === 10 || c === 13) return -1;
      p += 1;
    }
    return -1;
  };

  /** Consumes a regex literal starting at `start` (at `/`). Returns new index or -1 if unclosed. */
  const skipRegex = (start: number): number => {
    let p = start + 1;
    let inClass = false;
    while (p < len) {
      const c = source.charCodeAt(p);
      if (c === 92) {
        p += 2;
        continue;
      }
      if (c === 10 || c === 13) return -1;
      if (c === 91) {
        inClass = true;
      } else if (c === 93) {
        inClass = false;
      } else if (c === 47 && !inClass) {
        p += 1;
        while (p < len && isIdentPart(source.charCodeAt(p))) p += 1;
        return p;
      }
      p += 1;
    }
    return -1;
  };

  /** Enters a JSX open tag (`<Tag...`) or fragment (`<>`) iteratively on `stack`. Returns next index or -1 on failure. */
  const enterJsxTag = (start: number, mode: "code-entry" | "jsx-child"): number => {
    let p = start + 1;
    if (p < len && source.charCodeAt(p) === 62) {
      // Fragment `<>`
      if (mode === "code-entry") {
        if (!pushFrame({ kind: "jsx-text", tagDepth: 1 })) return -1;
      } else {
        const parent = stack[stack.length - 1];
        if (!parent || parent.kind !== "jsx-text") return -1;
        parent.tagDepth += 1;
      }
      return p + 1;
    }
    if (p >= len || !isIdentStart(source.charCodeAt(p))) return -1;
    while (p < len) {
      const c = source.charCodeAt(p);
      if (isIdentPart(c) || c === 46 || c === 45 || c === 58) {
        p += 1;
      } else {
        break;
      }
    }
    if (!pushFrame({ kind: "jsx-tag", mode, angleDepth: 0, sawGenericMarker: false })) return -1;
    return p;
  };

  while (i < len) {
    if (metrics) metrics.steps += 1;
    const top = stack[stack.length - 1]!;
    if (top.kind === "template") {
      const c = source.charCodeAt(i);
      if (c === 92) {
        i += 2;
        continue;
      }
      if (c === 96) {
        stack.pop();
        i += 1;
        const parent = stack[stack.length - 1];
        if (parent && parent.kind === "code") parent.prev = "literal";
        continue;
      }
      if (c === 36 && i + 1 < len && source.charCodeAt(i + 1) === 123) {
        if (
          !pushFrame({
            kind: "code",
            braces: 0,
            parens: 0,
            brackets: 0,
            stopOnBrace: true,
            prev: "start",
          })
        )
          return null;
        i += 2;
        continue;
      }
      i += 1;
      continue;
    }

    if (top.kind === "jsx-tag") {
      const c = source.charCodeAt(i);
      if (isWhitespace(c)) {
        i += 1;
        continue;
      }
      if (c === 47 && i + 1 < len && source.charCodeAt(i + 1) === 62 && top.angleDepth === 0) {
        stack.pop();
        i += 2;
        if (top.mode === "code-entry") {
          const parent = stack[stack.length - 1];
          if (parent && parent.kind === "code") parent.prev = "literal";
        }
        continue;
      }
      if (c === 62) {
        if (top.angleDepth > 0) {
          top.angleDepth -= 1;
          i += 1;
          continue;
        }
        stack.pop();
        i += 1;
        if (top.mode === "code-entry") {
          if (top.sawGenericMarker) {
            const parent = stack[stack.length - 1];
            if (parent && parent.kind === "code") parent.prev = "op";
          } else {
            if (!pushFrame({ kind: "jsx-text", tagDepth: 1 })) return null;
          }
        } else {
          const parent = stack[stack.length - 1];
          if (parent && parent.kind === "jsx-text") parent.tagDepth += 1;
        }
        continue;
      }
      if (c === 60) {
        top.angleDepth += 1;
        i += 1;
        continue;
      }
      if (c === 44 && top.angleDepth === 0) {
        top.sawGenericMarker = true;
        i += 1;
        continue;
      }
      if (c === 34 || c === 39) {
        let q = i + 1;
        while (q < len && source.charCodeAt(q) !== c) q += 1;
        if (q >= len) return null;
        i = q + 1;
        continue;
      }
      if (c === 123) {
        if (
          !pushFrame({
            kind: "code",
            braces: 0,
            parens: 0,
            brackets: 0,
            stopOnBrace: true,
            prev: "start",
          })
        )
          return null;
        i += 1;
        continue;
      }
      if (c === 47 && i + 1 < len) {
        const n = source.charCodeAt(i + 1);
        if (n === 47) {
          i += 2;
          while (i < len && source.charCodeAt(i) !== 10) i += 1;
          continue;
        }
        if (n === 42) {
          const end = source.indexOf("*/", i + 2);
          if (end < 0) return null;
          i = end + 2;
          continue;
        }
      }
      if (isIdentStart(c)) {
        const wordStart = i;
        i += 1;
        while (i < len && (isIdentPart(source.charCodeAt(i)) || source.charCodeAt(i) === 45))
          i += 1;
        const word = source.slice(wordStart, i);
        if (word === "extends" && top.angleDepth === 0) {
          let look = i;
          while (look < len && isWhitespace(source.charCodeAt(look))) look += 1;
          if (look < len && source.charCodeAt(look) !== 61) top.sawGenericMarker = true;
        }
        continue;
      }
      i += 1;
      continue;
    }

    if (top.kind === "jsx-text") {
      const c = source.charCodeAt(i);
      if (c === 123) {
        if (
          !pushFrame({
            kind: "code",
            braces: 0,
            parens: 0,
            brackets: 0,
            stopOnBrace: true,
            prev: "start",
          })
        )
          return null;
        i += 1;
        continue;
      }
      if (c === 60) {
        if (i + 1 < len && source.charCodeAt(i + 1) === 47) {
          // Closing tag `</...>` or `</>`
          const close = source.indexOf(">", i + 2);
          if (close < 0) return null;
          i = close + 1;
          top.tagDepth -= 1;
          if (top.tagDepth <= 0) {
            stack.pop();
            const parent = stack[stack.length - 1];
            if (parent && parent.kind === "code") parent.prev = "literal";
          }
          continue;
        }
        if (
          i + 1 < len &&
          (source.charCodeAt(i + 1) === 62 || isIdentStart(source.charCodeAt(i + 1)))
        ) {
          const nextIdx = enterJsxTag(i, "jsx-child");
          if (nextIdx < 0) return null;
          i = nextIdx;
          continue;
        }
      }
      i += 1;
      continue;
    }

    // top.kind === "code"
    const c = source.charCodeAt(i);

    // Whitespace
    if (isWhitespace(c)) {
      if ((c === 10 || c === 13) && isAtTopLevel()) {
        const last = tokens[tokens.length - 1];
        if (last && last.kind !== "newline") {
          tokens.push({ kind: "newline", value: "\n", start: i, end: i + 1 });
        }
      }
      i += 1;
      continue;
    }

    // Comments or regex or `/`
    if (c === 47) {
      const next = i + 1 < len ? source.charCodeAt(i + 1) : -1;
      if (next === 47) {
        i += 2;
        while (i < len && source.charCodeAt(i) !== 10) i += 1;
        continue;
      }
      if (next === 42) {
        const end = source.indexOf("*/", i + 2);
        if (end < 0) return null;
        i = end + 2;
        continue;
      }
      if (
        top.prev === "start" ||
        top.prev === "op" ||
        top.prev === "punct-open" ||
        top.prev === "keyword-expr"
      ) {
        const after = skipRegex(i);
        if (after < 0) return null;
        i = after;
        top.prev = "literal";
        continue;
      }
      if (isAtTopLevel()) tokens.push({ kind: "punct", value: "/", start: i, end: i + 1 });
      top.prev = "op";
      i += 1;
      continue;
    }

    // Strings
    if (c === 34 || c === 39) {
      const after = skipString(i, c);
      if (after < 0) return null;
      if (isAtTopLevel()) {
        tokens.push({ kind: "string", value: source.slice(i, after), start: i, end: after });
      }
      top.prev = "literal";
      i = after;
      continue;
    }

    // Template literal
    if (c === 96) {
      if (!pushFrame({ kind: "template" })) return null;
      i += 1;
      continue;
    }

    // JSX opening tag or TS generic in expression position
    if (
      c === 60 &&
      (top.prev === "start" ||
        top.prev === "op" ||
        top.prev === "punct-open" ||
        top.prev === "keyword-expr") &&
      i + 1 < len &&
      (source.charCodeAt(i + 1) === 62 || isIdentStart(source.charCodeAt(i + 1)))
    ) {
      const nextIdx = enterJsxTag(i, "code-entry");
      if (nextIdx < 0) return null;
      i = nextIdx;
      continue;
    }

    // Braces
    if (c === 123) {
      if (isAtTopLevel()) tokens.push({ kind: "punct", value: "{", start: i, end: i + 1 });
      top.braces += 1;
      top.prev = "punct-open";
      i += 1;
      continue;
    }
    if (c === 125) {
      if (top.braces === 0) {
        if (top.stopOnBrace) {
          stack.pop();
          i += 1;
          continue;
        }
        return null;
      }
      top.braces -= 1;
      if (isAtTopLevel()) tokens.push({ kind: "punct", value: "}", start: i, end: i + 1 });
      top.prev = "punct-close";
      i += 1;
      continue;
    }

    // Parens
    if (c === 40) {
      if (isAtTopLevel()) tokens.push({ kind: "punct", value: "(", start: i, end: i + 1 });
      top.parens += 1;
      top.prev = "punct-open";
      i += 1;
      continue;
    }
    if (c === 41) {
      if (top.parens === 0) return null;
      top.parens -= 1;
      if (isAtTopLevel()) tokens.push({ kind: "punct", value: ")", start: i, end: i + 1 });
      top.prev = "punct-close";
      i += 1;
      continue;
    }

    // Brackets
    if (c === 91) {
      if (isAtTopLevel()) tokens.push({ kind: "punct", value: "[", start: i, end: i + 1 });
      top.brackets += 1;
      top.prev = "punct-open";
      i += 1;
      continue;
    }
    if (c === 93) {
      if (top.brackets === 0) return null;
      top.brackets -= 1;
      if (isAtTopLevel()) tokens.push({ kind: "punct", value: "]", start: i, end: i + 1 });
      top.prev = "punct-close";
      i += 1;
      continue;
    }

    // Identifiers & keywords
    if (isIdentStart(c)) {
      const startPos = i;
      i += 1;
      while (i < len && isIdentPart(source.charCodeAt(i))) i += 1;
      const word = source.slice(startPos, i);
      if (isAtTopLevel()) tokens.push({ kind: "ident", value: word, start: startPos, end: i });
      top.prev = EXPR_PREFIX_KEYWORDS.has(word) ? "keyword-expr" : "ident";
      continue;
    }

    // Numbers
    if (c >= 48 && c <= 57) {
      const startPos = i;
      i += 1;
      while (i < len) {
        const ch = source.charCodeAt(i);
        if (isIdentPart(ch) || ch === 46) i += 1;
        else break;
      }
      if (isAtTopLevel())
        tokens.push({ kind: "number", value: source.slice(startPos, i), start: startPos, end: i });
      top.prev = "literal";
      continue;
    }

    // Arrow `=>`
    if (c === 61 && i + 1 < len && source.charCodeAt(i + 1) === 62) {
      if (isAtTopLevel()) tokens.push({ kind: "punct", value: "=>", start: i, end: i + 2 });
      top.prev = "op";
      i += 2;
      continue;
    }

    // Other single punctuation
    const ch = source[i]!;
    if (isAtTopLevel()) tokens.push({ kind: "punct", value: ch, start: i, end: i + 1 });
    top.prev =
      ch === ";" ||
      ch === "," ||
      ch === ":" ||
      ch === "=" ||
      ch === "?" ||
      ch === "!" ||
      ch === "&" ||
      ch === "|" ||
      ch === "+" ||
      ch === "-" ||
      ch === "*" ||
      ch === "%" ||
      ch === "<" ||
      ch === ">"
        ? "op"
        : "punct-close";
    i += 1;
  }

  if (stack.length !== 1) return null;
  const root = stack[0]!;
  if (root.kind !== "code" || root.braces !== 0 || root.parens !== 0 || root.brackets !== 0)
    return null;
  return tokens;
}

/** Decodes a plain single- or double-quoted JS string literal. */
function decodeSimpleString(raw: string): string | null {
  if (raw.length < 2) return null;
  const quote = raw[0];
  if ((quote !== '"' && quote !== "'") || raw[raw.length - 1] !== quote) return null;
  let out = "";
  for (let i = 1; i < raw.length - 1; i += 1) {
    const ch = raw[i]!;
    if (ch !== "\\") {
      out += ch;
      continue;
    }
    i += 1;
    if (i >= raw.length - 1) return null;
    const esc = raw[i]!;
    if (esc === "n") out += "\n";
    else if (esc === "r") out += "\r";
    else if (esc === "t") out += "\t";
    else if (esc === "\\" || esc === '"' || esc === "'") out += esc;
    else out += esc;
  }
  return out;
}

/** Parses static literal fields `{ width?, height?, title? }` from a `meta` object literal slice. */
function parseStaticMetaObject(objectSource: string): CanvasCardMeta {
  const meta: CanvasCardMeta = {};
  const len = objectSource.length;
  let i = 0;
  // Expect leading `{` and trailing `}`
  if (objectSource[0] !== "{" || objectSource[len - 1] !== "}") return meta;
  i = 1;
  const end = len - 1;

  const skipWs = () => {
    while (i < end) {
      const c = objectSource.charCodeAt(i);
      if (isWhitespace(c)) {
        i += 1;
        continue;
      }
      if (c === 47 && i + 1 < end && objectSource.charCodeAt(i + 1) === 47) {
        i += 2;
        while (i < end && objectSource.charCodeAt(i) !== 10) i += 1;
        continue;
      }
      if (c === 47 && i + 1 < end && objectSource.charCodeAt(i + 1) === 42) {
        const close = objectSource.indexOf("*/", i + 2);
        if (close < 0 || close >= end) {
          i = end;
          return;
        }
        i = close + 2;
        continue;
      }
      break;
    }
  };

  const skipToNextProp = () => {
    let depth = 0;
    while (i < end) {
      const c = objectSource.charCodeAt(i);
      if (c === 34 || c === 39) {
        i += 1;
        while (i < end) {
          const qc = objectSource.charCodeAt(i);
          if (qc === 92) i += 2;
          else if (qc === c) {
            i += 1;
            break;
          } else i += 1;
        }
        continue;
      }
      if (c === 123 || c === 40 || c === 91) depth += 1;
      else if (c === 125 || c === 41 || c === 93) depth = Math.max(0, depth - 1);
      else if (c === 44 && depth === 0) {
        i += 1;
        return;
      }
      i += 1;
    }
  };

  while (i < end) {
    skipWs();
    if (i >= end) break;
    // Key: ident or simple string
    let key: string | null = null;
    const c = objectSource.charCodeAt(i);
    if (isIdentStart(c)) {
      const s = i;
      i += 1;
      while (i < end && isIdentPart(objectSource.charCodeAt(i))) i += 1;
      key = objectSource.slice(s, i);
    } else if (c === 34 || c === 39) {
      const s = i;
      i += 1;
      while (i < end && objectSource.charCodeAt(i) !== c) {
        if (objectSource.charCodeAt(i) === 92) i += 2;
        else i += 1;
      }
      if (i < end) {
        i += 1;
        key = decodeSimpleString(objectSource.slice(s, i));
      }
    }
    if (!key) {
      skipToNextProp();
      continue;
    }
    skipWs();
    if (i >= end || objectSource.charCodeAt(i) !== 58) {
      skipToNextProp();
      continue;
    }
    i += 1; // consume `:`
    skipWs();
    if (i >= end) break;

    const valStart = i;
    const vc = objectSource.charCodeAt(i);
    if ((key === "width" || key === "height") && vc >= 48 && vc <= 57) {
      while (i < end) {
        const ch = objectSource.charCodeAt(i);
        if ((ch >= 48 && ch <= 57) || ch === 46) i += 1;
        else break;
      }
      const rawNum = objectSource.slice(valStart, i);
      skipWs();
      if (i >= end || objectSource.charCodeAt(i) === 44) {
        const num = Number(rawNum);
        if (Number.isFinite(num) && num > 0) {
          const min =
            key === "width" ? COMPONENT_FRAME_LIMITS.minWidth : COMPONENT_FRAME_LIMITS.minHeight;
          meta[key] = Math.min(COMPONENT_FRAME_LIMITS.maxViewport, Math.max(min, Math.round(num)));
        }
        if (i < end && objectSource.charCodeAt(i) === 44) i += 1;
        continue;
      }
      skipToNextProp();
      continue;
    }

    if (key === "title" && (vc === 34 || vc === 39)) {
      i += 1;
      while (i < end) {
        const qc = objectSource.charCodeAt(i);
        if (qc === 92) i += 2;
        else if (qc === vc) {
          i += 1;
          break;
        } else i += 1;
      }
      const rawStr = objectSource.slice(valStart, i);
      skipWs();
      if (i >= end || objectSource.charCodeAt(i) === 44) {
        const decoded = decodeSimpleString(rawStr);
        if (decoded !== null) {
          const cleaned = pageText(decoded, COMPONENT_DISCOVERY_LIMITS.titleChars);
          if (cleaned) meta.title = cleaned;
        }
        if (i < end && objectSource.charCodeAt(i) === 44) i += 1;
        continue;
      }
      skipToNextProp();
      continue;
    }

    skipToNextProp();
  }

  return meta;
}

/** Parses named export list `{ A, internal as Outline, type T }` from the exact slice between `{` and `}`. */
function parseExportListSlice(slice: string): string[] | null {
  const inner = slice.slice(1, -1);
  const exports: string[] = [];
  const len = inner.length;
  let i = 0;

  const readWord = (): string | null => {
    while (i < len) {
      const c = inner.charCodeAt(i);
      if (isWhitespace(c)) {
        i += 1;
        continue;
      }
      if (c === 47 && i + 1 < len && inner.charCodeAt(i + 1) === 47) {
        i += 2;
        while (i < len && inner.charCodeAt(i) !== 10) i += 1;
        continue;
      }
      if (c === 47 && i + 1 < len && inner.charCodeAt(i + 1) === 42) {
        const close = inner.indexOf("*/", i + 2);
        if (close < 0) return null;
        i = close + 2;
        continue;
      }
      break;
    }
    if (i >= len) return "";
    const c = inner.charCodeAt(i);
    if (c === 44) return ",";
    if (isIdentStart(c)) {
      const s = i;
      i += 1;
      while (i < len && isIdentPart(inner.charCodeAt(i))) i += 1;
      return inner.slice(s, i);
    }
    return null;
  };

  while (i < len) {
    const first = readWord();
    if (first === null) return null;
    if (first === "") break;
    if (first === ",") {
      i += 1;
      continue;
    }

    let local = first;
    let isTypeOnly = false;
    if (local === "type") {
      const peekPos = i;
      const second = readWord();
      if (second === null) return null;
      if (second !== "" && second !== "," && second !== "as") {
        isTypeOnly = true;
        local = second;
      } else {
        i = peekPos;
      }
    }

    let exported = local;
    let consumedComma = false;
    const afterLocalPos = i;
    const maybeAs = readWord();
    if (maybeAs === null) return null;
    if (maybeAs === "as") {
      const alias = readWord();
      if (!alias || alias === ",") return null;
      exported = alias;
    } else if (maybeAs === ",") {
      i += 1;
      consumedComma = true;
    } else if (maybeAs !== "") {
      return null;
    } else {
      i = afterLocalPos;
    }

    if (!isTypeOnly && isComponentExportName(exported)) {
      exports.push(exported);
    }

    if (!consumedComma) {
      const next = readWord();
      if (next === null) return null;
      if (next === ",") i += 1;
      else if (next === "") break;
      else return null;
    }
  }

  return exports;
}

/**
 * `ALL_CAPS_CONSTANTS` (2+ uppercase/digit/underscore chars, no lowercase) are skipped ONLY
 * when their initializer is a plain data literal (`{`, `[`, string, number, boolean/null),
 * so acronym components like `export const CTA = () => <button />` or `FAQ = memo(...)` stay (n2-R2).
 */
const ALL_CAPS_CONSTANT = /^[A-Z][A-Z0-9_]+$/u;
const LITERAL_KEYWORDS = new Set(["true", "false", "null", "undefined"]);

function isPlainDataInitializer(tok: Token | undefined): boolean {
  if (!tok) return false;
  if (tok.kind === "string" || tok.kind === "number") return true;
  if (tok.kind === "punct" && (tok.value === "{" || tok.value === "[")) return true;
  if (tok.kind === "ident" && LITERAL_KEYWORDS.has(tok.value)) return true;
  return false;
}

/**
 * Scans a `*.canvas.{tsx,jsx}` source file for uppercase-initial named exports
 * and optional static `export const meta = { width?, height?, title? }`.
 * Never throws: malformed or excessively nested inputs answer `{ status: "unreadable" }`.
 */
export function scanCanvasFile(source: string): ScanCanvasFileResult {
  try {
    return scanCanvasFileInner(source);
  } catch {
    return { status: "unreadable" };
  }
}

/** Deterministic step-counter wrapper for linear-time O(n) tests (n3-R2). */
export function scanCanvasFileWithStatsForTests(source: string): {
  result: ScanCanvasFileResult;
  steps: number;
} {
  const metrics = { steps: 0 };
  try {
    const result = scanCanvasFileInner(source, metrics);
    return { result, steps: metrics.steps };
  } catch {
    return { result: { status: "unreadable" }, steps: metrics.steps };
  }
}

function scanCanvasFileInner(source: string, metrics?: { steps: number }): ScanCanvasFileResult {
  const rawTokens = tokenizeTopLevel(source, metrics);
  if (rawTokens === null) return { status: "unreadable" };

  // Helper to skip newlines when advancing inside an export header
  const nextMeaningful = (from: number): number => {
    let idx = from;
    while (idx < rawTokens.length && rawTokens[idx]!.kind === "newline") idx += 1;
    return idx;
  };

  const names: string[] = [];
  const seen = new Set<string>();
  let meta: CanvasCardMeta | undefined;

  const record = (name: string) => {
    if (!isComponentExportName(name) || seen.has(name)) return;
    if (names.length >= COMPONENT_DISCOVERY_LIMITS.maxExportsPerFile) return;
    seen.add(name);
    names.push(name);
  };

  let idx = 0;
  while (idx < rawTokens.length) {
    if (metrics) metrics.steps += 1;
    const tok = rawTokens[idx]!;
    if (tok.kind !== "ident" || tok.value !== "export") {
      idx += 1;
      continue;
    }
    const nextIdx = nextMeaningful(idx + 1);
    if (nextIdx >= rawTokens.length) return { status: "unreadable" };
    const next = rawTokens[nextIdx]!;

    // Skip `export default ...`, `export async ...`, `export class ...`, `export type/interface/enum/declare/namespace/abstract ...`, `export * ...`
    if (next.kind === "punct" && next.value === "*") {
      idx = nextIdx + 1;
      continue;
    }
    if (
      next.kind === "ident" &&
      (next.value === "default" ||
        next.value === "async" ||
        next.value === "class" ||
        next.value === "type" ||
        next.value === "interface" ||
        next.value === "enum" ||
        next.value === "declare" ||
        next.value === "namespace" ||
        next.value === "abstract")
    ) {
      idx = nextIdx + 1;
      continue;
    }

    // `export function Name(...) { ... }` (skip generator `export function*`)
    if (next.kind === "ident" && next.value === "function") {
      const nameIdx = nextMeaningful(nextIdx + 1);
      if (nameIdx >= rawTokens.length) return { status: "unreadable" };
      const nameTok = rawTokens[nameIdx]!;
      if (nameTok.kind === "punct" && nameTok.value === "*") {
        idx = nameIdx + 1;
        continue;
      }
      if (nameTok.kind !== "ident") return { status: "unreadable" };
      record(nameTok.value);
      idx = nameIdx + 1;
      continue;
    }

    // `export { A, B as C } [from "..."]`
    if (next.kind === "punct" && next.value === "{") {
      const closeIdx = nextIdx + 1;
      if (
        closeIdx >= rawTokens.length ||
        rawTokens[closeIdx]!.kind !== "punct" ||
        rawTokens[closeIdx]!.value !== "}"
      ) {
        return { status: "unreadable" };
      }
      const slice = source.slice(next.start, rawTokens[closeIdx]!.end);
      const parsedNames = parseExportListSlice(slice);
      if (parsedNames === null) return { status: "unreadable" };
      for (const n of parsedNames) record(n);
      idx = closeIdx + 1;
      continue;
    }

    // `export const | let | var Name = ...`
    if (
      next.kind === "ident" &&
      (next.value === "const" || next.value === "let" || next.value === "var")
    ) {
      const nameIdx = nextMeaningful(nextIdx + 1);
      if (nameIdx >= rawTokens.length) return { status: "unreadable" };
      const nameTok = rawTokens[nameIdx]!;
      if (nameTok.kind !== "ident") {
        // Destructured export like `export const { A } = ...` -> not a valid card; malformed `export const = 1` -> unreadable
        if (nameTok.kind === "punct" && (nameTok.value === "{" || nameTok.value === "[")) {
          idx = nameIdx + 1;
          continue;
        }
        return { status: "unreadable" };
      }
      if (nameTok.value === "meta") {
        // m2-R2: strictly O(n) single-pass lookahead — stops at newline, `;`, or next `export`,
        // advances `idx` past scanned tokens, and parses only the first `meta` declaration.
        let scan = nameIdx + 1;
        while (scan < rawTokens.length) {
          if (metrics) metrics.steps += 1;
          const st = rawTokens[scan]!;
          if (
            st.kind === "newline" ||
            (st.kind === "punct" && st.value === ";") ||
            (st.kind === "ident" && st.value === "export")
          ) {
            break;
          }
          if (st.kind === "punct" && st.value === "=") {
            if (meta === undefined) {
              const valIdx = nextMeaningful(scan + 1);
              if (
                valIdx + 1 < rawTokens.length &&
                rawTokens[valIdx]!.kind === "punct" &&
                rawTokens[valIdx]!.value === "{" &&
                rawTokens[valIdx + 1]!.kind === "punct" &&
                rawTokens[valIdx + 1]!.value === "}"
              ) {
                meta = parseStaticMetaObject(
                  source.slice(rawTokens[valIdx]!.start, rawTokens[valIdx + 1]!.end),
                );
                scan = valIdx + 2;
                break;
              }
            }
            scan += 1;
            break;
          }
          scan += 1;
        }
        idx = scan;
        continue;
      }
      if (ALL_CAPS_CONSTANT.test(nameTok.value)) {
        // n2-R2: skip ALL_CAPS bindings only when initialized to a plain data literal, keeping `CTA = () => ...` / `FAQ = memo(...)`.
        let scan = nameIdx + 1;
        let isData = false;
        while (scan < rawTokens.length) {
          if (metrics) metrics.steps += 1;
          const st = rawTokens[scan]!;
          if (
            st.kind === "newline" ||
            (st.kind === "punct" && st.value === ";") ||
            (st.kind === "ident" && st.value === "export")
          ) {
            break;
          }
          if (st.kind === "punct" && st.value === "=") {
            const valIdx = nextMeaningful(scan + 1);
            isData = isPlainDataInitializer(rawTokens[valIdx]);
            scan += 1;
            break;
          }
          scan += 1;
        }
        if (!isData) record(nameTok.value);
        idx = scan;
        continue;
      }
      record(nameTok.value);
      idx = nameIdx + 1;
      continue;
    }

    idx = nextIdx + 1;
  }

  const cards: ScannedCanvasCard[] = names.map((exportName) => ({
    exportName,
    ...(meta?.width !== undefined ? { width: meta.width } : {}),
    ...(meta?.height !== undefined ? { height: meta.height } : {}),
  }));
  return { status: "ok", ...(meta ? { meta } : {}), cards };
}

/** Derives a human-readable default title from a `*.canvas.{tsx,jsx}` filename (e.g. `src/ui/Button.canvas.tsx` -> `"Button"`). */
export function defaultCanvasFileTitle(relativeFile: string): string {
  const base = relativeFile.split("/").pop() ?? relativeFile;
  const stem = base.replace(/\.canvas\.(?:tsx|jsx)$/u, "");
  return pageText(stem, COMPONENT_DISCOVERY_LIMITS.titleChars) || "Components";
}
