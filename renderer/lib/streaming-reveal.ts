export const STREAMING_REVEAL_HANDOFF_MS = 200;
export const STREAMING_REVEAL_FALLBACK_MS = 2_000;
/** How long newly released text takes to fade in (matches styles.css). */
export const STREAMING_REVEAL_FADE_MS = 450;

export type StreamingRevealBlockKind = "prose" | "markdown";

export interface StreamingRevealUnit {
  id: string;
  text: string;
  /** Where this unit's source ends in the response. */
  end: number;
  /**
   * Set only while a fenced code block is still open. Its source grows every
   * line, so it renders as plain monospaced text and is highlighted once the
   * closing fence (or the end of the turn) settles it.
   */
  openCode?: { code: string; lang?: string };
  /**
   * Set once a top-level fence has closed. The block keeps rendering through
   * the same code component, which gains highlighting in place.
   */
  fence?: { code: string; lang?: string };
}

export interface StreamingRevealUnitParts {
  leadingWhitespace: string;
  markdown: string;
  trailingWhitespace: string;
}

export interface StreamingRevealBlock {
  id: string;
  kind: StreamingRevealBlockKind;
  units: StreamingRevealUnit[];
}

interface SourceLine {
  start: number;
  text: string;
  body: string;
  closed: boolean;
}

const PROSE_WORD_GROUP_MIN = 72;
const AMBIGUOUS_LINE_START = /^[\s]*[#>\-*+`|=]/u;
const ORDERED_LIST_START = /^[\s]*\d+[.)]?(?:\s|$)/u;
const LIST_LINE = /^[\s]*(?:[-*+]|\d+[.)])\s+/u;
const HEADING_OR_QUOTE = /^[\s]*(?:#{1,6}\s|>|-{3,}\s*$|\*{3,}\s*$|_{3,}\s*$)/u;
const TABLE_SEPARATOR = /^[\s]*\|?[\s:]*-{3,}/u;
const POSSIBLE_TABLE_SEPARATOR = /^[\s]*\|?[\s:|-]*$/u;

/**
 * Markdown parsers trim boundary whitespace when each reveal unit is parsed in
 * isolation. Keep that whitespace as sibling text so adjacent units retain the
 * exact source spacing while their balanced Markdown still renders normally.
 */
export function splitStreamingRevealUnit(text: string): StreamingRevealUnitParts {
  const leadingWhitespace = /^\s+/u.exec(text)?.[0] ?? "";
  if (leadingWhitespace.length === text.length) {
    return { leadingWhitespace, markdown: "", trailingWhitespace: "" };
  }
  const remainder = text.slice(leadingWhitespace.length);
  const trailingWhitespace = /\s+$/u.exec(remainder)?.[0] ?? "";
  return {
    leadingWhitespace,
    markdown: remainder.slice(0, remainder.length - trailingWhitespace.length),
    trailingWhitespace,
  };
}

function sourceLines(text: string, isComplete: boolean, baseOffset = 0): SourceLine[] {
  const lines: SourceLine[] = [];
  let start = 0;
  while (start < text.length) {
    const newline = text.indexOf("\n", start);
    if (newline >= 0) {
      const value = text.slice(start, newline + 1);
      lines.push({
        start: baseOffset + start,
        text: value,
        body: value.slice(0, -1),
        closed: true,
      });
      start = newline + 1;
      continue;
    }
    const value = text.slice(start);
    lines.push({ start: baseOffset + start, text: value, body: value, closed: isComplete });
    break;
  }
  return lines;
}

function unambiguousOpenProse(line: string): boolean {
  if (!line.trim()) return false;
  if (AMBIGUOUS_LINE_START.test(line)) return false;
  if (ORDERED_LIST_START.test(line)) {
    const trimmed = line.trimStart();
    const digits = /^\d+/u.exec(trimmed)?.[0] ?? "";
    const rest = trimmed.slice(digits.length);
    if (!rest || rest === "." || rest === ")") return false;
    if (/^[.)]\s/u.test(rest)) return false;
  }
  return true;
}

const UNICODE_WORD_CHAR = /^[\p{L}\p{N}]$/u;

function isWordCodePoint(codePoint: number): boolean {
  if (codePoint < 128) {
    return (
      (codePoint >= 48 && codePoint <= 57) ||
      (codePoint >= 65 && codePoint <= 90) ||
      (codePoint >= 97 && codePoint <= 122)
    );
  }
  return UNICODE_WORD_CHAR.test(String.fromCodePoint(codePoint));
}

function isWhitespaceCode(code: number, text: string, index: number): boolean {
  if (code === 32 || code === 9 || code === 10 || code === 13) return true;
  if (code < 128) return code === 11 || code === 12;
  return /\s/u.test(text[index]!);
}

function isSentenceEnderCode(code: number): boolean {
  return code === 46 || code === 33 || code === 63 || code === 0x2026;
}

function isTrailingCloserCode(code: number): boolean {
  return (
    code === 34 || code === 39 || code === 41 || code === 93 || code === 0x201d || code === 0x2019
  );
}

interface InlineBalanceSnapshot {
  stage1PrevWord: boolean;
  stage1PendingDelim: "" | "*" | "_";
  stage2PendingStar: boolean;
  doubleStarOdd: boolean;
  stage3PendingUnderscore: boolean;
  doubleUnderscoreOdd: boolean;
  stage4PendingTilde: boolean;
  doubleTildeOdd: boolean;
  singleStarOdd: boolean;
  singleUnderscoreOdd: boolean;
  bracketBalance: number;
  parenBalance: number;
  hasCloseBracketOpenParen: boolean;
  stage5PrevCloseBracket: boolean;
}

/**
 * Incremental O(1)-per-character tracker for inline Markdown balance across the
 * open prose slice `text[currentStart .. index]`. Mirrors protected spans
 * (backslash escapes, multi-backtick code, `$...$`/`$$...$$` math), intra-word
 * `*`/`_` stripping, sequential `**`/`__`/`~~` removal, single `*`/`_` parity,
 * and `[`/`]`/`](`/`(`/`)` balance so whitespace checks run in O(1).
 */
class InlineBalanceTracker {
  private skipNextChar = false;
  private skipLowSurrogate = false;
  private backtickOpenTarget = 0;
  private backtickOpeningRemaining = 0;
  private backtickClosingRun = 0;
  private doubleDollarOpen = false;
  private doubleDollarOpeningSkip = false;
  private doubleDollarClosingSeen = false;
  private pendingDollarEnd = -1;
  private pendingDollarSnapshot: InlineBalanceSnapshot | null = null;

  private stage1PrevWord = false;
  private stage1PendingDelim: "" | "*" | "_" = "";
  private stage2PendingStar = false;
  private doubleStarOdd = false;
  private stage3PendingUnderscore = false;
  private doubleUnderscoreOdd = false;
  private stage4PendingTilde = false;
  private doubleTildeOdd = false;
  private singleStarOdd = false;
  private singleUnderscoreOdd = false;
  private bracketBalance = 0;
  private parenBalance = 0;
  private hasCloseBracketOpenParen = false;
  private stage5PrevCloseBracket = false;

  reset(): void {
    this.skipNextChar = false;
    this.skipLowSurrogate = false;
    this.backtickOpenTarget = 0;
    this.backtickOpeningRemaining = 0;
    this.backtickClosingRun = 0;
    this.doubleDollarOpen = false;
    this.doubleDollarOpeningSkip = false;
    this.doubleDollarClosingSeen = false;
    this.pendingDollarEnd = -1;
    this.pendingDollarSnapshot = null;

    this.stage1PrevWord = false;
    this.stage1PendingDelim = "";
    this.stage2PendingStar = false;
    this.doubleStarOdd = false;
    this.stage3PendingUnderscore = false;
    this.doubleUnderscoreOdd = false;
    this.stage4PendingTilde = false;
    this.doubleTildeOdd = false;
    this.singleStarOdd = false;
    this.singleUnderscoreOdd = false;
    this.bracketBalance = 0;
    this.parenBalance = 0;
    this.hasCloseBracketOpenParen = false;
    this.stage5PrevCloseBracket = false;
  }

  private captureSnapshot(): InlineBalanceSnapshot {
    return {
      stage1PrevWord: this.stage1PrevWord,
      stage1PendingDelim: this.stage1PendingDelim,
      stage2PendingStar: this.stage2PendingStar,
      doubleStarOdd: this.doubleStarOdd,
      stage3PendingUnderscore: this.stage3PendingUnderscore,
      doubleUnderscoreOdd: this.doubleUnderscoreOdd,
      stage4PendingTilde: this.stage4PendingTilde,
      doubleTildeOdd: this.doubleTildeOdd,
      singleStarOdd: this.singleStarOdd,
      singleUnderscoreOdd: this.singleUnderscoreOdd,
      bracketBalance: this.bracketBalance,
      parenBalance: this.parenBalance,
      hasCloseBracketOpenParen: this.hasCloseBracketOpenParen,
      stage5PrevCloseBracket: this.stage5PrevCloseBracket,
    };
  }

  private restoreSnapshot(snapshot: InlineBalanceSnapshot): void {
    this.skipNextChar = false;
    this.skipLowSurrogate = false;
    this.backtickOpenTarget = 0;
    this.backtickOpeningRemaining = 0;
    this.backtickClosingRun = 0;
    this.doubleDollarOpen = false;
    this.doubleDollarOpeningSkip = false;
    this.doubleDollarClosingSeen = false;

    this.stage1PrevWord = snapshot.stage1PrevWord;
    this.stage1PendingDelim = snapshot.stage1PendingDelim;
    this.stage2PendingStar = snapshot.stage2PendingStar;
    this.doubleStarOdd = snapshot.doubleStarOdd;
    this.stage3PendingUnderscore = snapshot.stage3PendingUnderscore;
    this.doubleUnderscoreOdd = snapshot.doubleUnderscoreOdd;
    this.stage4PendingTilde = snapshot.stage4PendingTilde;
    this.doubleTildeOdd = snapshot.doubleTildeOdd;
    this.singleStarOdd = snapshot.singleStarOdd;
    this.singleUnderscoreOdd = snapshot.singleUnderscoreOdd;
    this.bracketBalance = snapshot.bracketBalance;
    this.parenBalance = snapshot.parenBalance;
    this.hasCloseBracketOpenParen = snapshot.hasCloseBracketOpenParen;
    this.stage5PrevCloseBracket = snapshot.stage5PrevCloseBracket;
  }

  advance(text: string, index: number, code: number): void {
    if (
      this.backtickOpenTarget === 0 &&
      !this.doubleDollarOpen &&
      !this.skipNextChar &&
      !this.skipLowSurrogate &&
      this.stage1PendingDelim === "" &&
      !this.stage2PendingStar &&
      !this.stage3PendingUnderscore &&
      !this.stage4PendingTilde &&
      !this.stage5PrevCloseBracket
    ) {
      if ((code >= 97 && code <= 122) || (code >= 65 && code <= 90) || (code >= 48 && code <= 57)) {
        this.stage1PrevWord = true;
        return;
      }
      if (code === 32) {
        this.stage1PrevWord = false;
        return;
      }
    }

    if (index === this.pendingDollarEnd) {
      const snapshot = this.pendingDollarSnapshot!;
      this.pendingDollarEnd = -1;
      this.pendingDollarSnapshot = null;
      this.restoreSnapshot(snapshot);
      this.feedStage1(32, false);
      return;
    }

    if (this.backtickOpenTarget > 0) {
      if (this.backtickOpeningRemaining > 0) {
        this.backtickOpeningRemaining -= 1;
        return;
      }
      if (code === 96) {
        this.backtickClosingRun += 1;
        if (this.backtickClosingRun === this.backtickOpenTarget) {
          this.backtickOpenTarget = 0;
          this.backtickClosingRun = 0;
          this.feedStage1(32, false);
        }
      } else {
        this.backtickClosingRun = 0;
      }
      return;
    }

    if (this.doubleDollarOpen) {
      if (this.doubleDollarOpeningSkip) {
        this.doubleDollarOpeningSkip = false;
        return;
      }
      if (code === 36) {
        if (this.doubleDollarClosingSeen) {
          this.doubleDollarOpen = false;
          this.doubleDollarClosingSeen = false;
          this.feedStage1(32, false);
        } else {
          this.doubleDollarClosingSeen = true;
        }
      } else {
        this.doubleDollarClosingSeen = false;
      }
      return;
    }

    if (this.skipNextChar) {
      this.skipNextChar = false;
      return;
    }

    if (this.skipLowSurrogate) {
      this.skipLowSurrogate = false;
      return;
    }

    if (code === 92) {
      this.feedStage1(32, false);
      this.skipNextChar = true;
      return;
    }

    if (code === 96) {
      let runLength = 1;
      while (index + runLength < text.length && text.charCodeAt(index + runLength) === 96) {
        runLength += 1;
      }
      this.backtickOpenTarget = runLength;
      this.backtickOpeningRemaining = runLength - 1;
      this.backtickClosingRun = 0;
      return;
    }

    if (code === 36) {
      if (index + 1 < text.length && text.charCodeAt(index + 1) === 36) {
        this.doubleDollarOpen = true;
        this.doubleDollarOpeningSkip = true;
        this.doubleDollarClosingSeen = false;
        return;
      }
      const nextDollar = text.indexOf("$", index + 1);
      if (nextDollar >= 0) {
        this.pendingDollarSnapshot = this.captureSnapshot();
        this.pendingDollarEnd = nextDollar;
      }
      this.feedStage1(36, false);
      return;
    }

    if (code >= 0xd800 && code <= 0xdbff && index + 1 < text.length) {
      const nextCode = text.charCodeAt(index + 1);
      if (nextCode >= 0xdc00 && nextCode <= 0xdfff) {
        const codePoint = ((code - 0xd800) << 10) + (nextCode - 0xdc00) + 0x10000;
        this.skipLowSurrogate = true;
        this.feedStage1(0, isWordCodePoint(codePoint));
        return;
      }
    }

    this.feedStage1(code, isWordCodePoint(code));
  }

  private feedStage1(code: number, isWord: boolean): void {
    if (this.stage1PendingDelim !== "") {
      if (isWord) {
        this.stage1PendingDelim = "";
        this.stage1PrevWord = true;
        this.feedStage2(0);
        return;
      }
      const delimCode = this.stage1PendingDelim === "*" ? 42 : 95;
      this.stage1PendingDelim = "";
      this.feedStage2(delimCode);
    }

    if ((code === 42 || code === 95) && this.stage1PrevWord) {
      this.stage1PendingDelim = code === 42 ? "*" : "_";
      this.stage1PrevWord = false;
      return;
    }

    this.stage1PrevWord = isWord;
    this.feedStage2(code);
  }

  private feedStage2(code: number): void {
    if (code === 42) {
      if (this.stage2PendingStar) {
        this.stage2PendingStar = false;
        this.doubleStarOdd = !this.doubleStarOdd;
      } else {
        this.stage2PendingStar = true;
      }
      return;
    }
    if (this.stage2PendingStar) {
      this.stage2PendingStar = false;
      this.feedStage3(42);
    }
    this.feedStage3(code);
  }

  private feedStage3(code: number): void {
    if (code === 95) {
      if (this.stage3PendingUnderscore) {
        this.stage3PendingUnderscore = false;
        this.doubleUnderscoreOdd = !this.doubleUnderscoreOdd;
      } else {
        this.stage3PendingUnderscore = true;
      }
      return;
    }
    if (this.stage3PendingUnderscore) {
      this.stage3PendingUnderscore = false;
      this.feedStage4(95);
    }
    this.feedStage4(code);
  }

  private feedStage4(code: number): void {
    if (code === 126) {
      if (this.stage4PendingTilde) {
        this.stage4PendingTilde = false;
        this.doubleTildeOdd = !this.doubleTildeOdd;
      } else {
        this.stage4PendingTilde = true;
      }
      return;
    }
    if (this.stage4PendingTilde) {
      this.stage4PendingTilde = false;
      this.feedStage5(126);
    }
    this.feedStage5(code);
  }

  private feedStage5(code: number): void {
    if (code === 42) {
      this.singleStarOdd = !this.singleStarOdd;
      this.stage5PrevCloseBracket = false;
    } else if (code === 95) {
      this.singleUnderscoreOdd = !this.singleUnderscoreOdd;
      this.stage5PrevCloseBracket = false;
    } else if (code === 91) {
      this.bracketBalance += 1;
      this.stage5PrevCloseBracket = false;
    } else if (code === 93) {
      this.bracketBalance -= 1;
      this.stage5PrevCloseBracket = true;
    } else if (code === 40) {
      this.parenBalance += 1;
      if (this.stage5PrevCloseBracket) this.hasCloseBracketOpenParen = true;
      this.stage5PrevCloseBracket = false;
    } else if (code === 41) {
      this.parenBalance -= 1;
      this.stage5PrevCloseBracket = false;
    } else {
      this.stage5PrevCloseBracket = false;
    }
  }

  isBalanced(): boolean {
    if (this.backtickOpenTarget > 0 || this.doubleDollarOpen) return false;
    if (this.doubleStarOdd || this.doubleUnderscoreOdd || this.doubleTildeOdd) return false;
    const singleStarOdd =
      this.singleStarOdd !== (this.stage1PendingDelim === "*" || this.stage2PendingStar);
    const singleUnderscoreOdd =
      this.singleUnderscoreOdd !==
      (this.stage1PendingDelim === "_" || this.stage3PendingUnderscore);
    if (singleStarOdd || singleUnderscoreOdd) return false;
    if (this.bracketBalance !== 0) return false;
    if (this.hasCloseBracketOpenParen && this.parenBalance !== 0) return false;
    return true;
  }
}

function proseUnits(
  text: string,
  start: number,
  closed: boolean,
  forceFinalRemainder = false,
): StreamingRevealUnit[] {
  const units: StreamingRevealUnit[] = [];
  const balance = new InlineBalanceTracker();
  let currentStart = 0;
  let pendingSentenceEnd = false;

  const emit = (end: number, force = false) => {
    if (end <= currentStart) return;
    if (!force && !balance.isBalanced()) return;
    units.push({
      id: `prose-${start + currentStart}-${start + end}`,
      text: text.slice(currentStart, end),
      end: start + end,
    });
    currentStart = end;
    pendingSentenceEnd = false;
    balance.reset();
  };

  for (let index = 0; index < text.length; index += 1) {
    const code = text.charCodeAt(index);
    balance.advance(text, index, code);
    if (code === 10) {
      emit(index + 1);
      continue;
    }
    if (
      isWhitespaceCode(code, text, index) &&
      (index + 1 - currentStart >= PROSE_WORD_GROUP_MIN || pendingSentenceEnd)
    ) {
      emit(index + 1);
      continue;
    }
    if (isSentenceEnderCode(code)) {
      pendingSentenceEnd = true;
    } else if (!(pendingSentenceEnd && isTrailingCloserCode(code))) {
      pendingSentenceEnd = false;
    }
  }

  if (closed && currentStart < text.length) emit(text.length, forceFinalRemainder);
  return units;
}

function atomicMarkdownBlock(
  lines: SourceLine[],
  text: string,
  code?: Pick<StreamingRevealUnit, "openCode" | "fence">,
): StreamingRevealBlock {
  const start = lines[0]!.start;
  const last = lines[lines.length - 1]!;
  return {
    id: `markdown-${start}`,
    kind: "markdown",
    units: [{ id: `markdown-${start}`, text, end: last.start + last.text.length, ...code }],
  };
}

/** The language CodeBlock would read from the fence's info string. */
function fenceLanguage(info: string): string | undefined {
  return /^\w+/u.exec(info.trim().split(/\s/u)[0] ?? "")?.[0];
}

function closingFenceIndex(lines: SourceLine[], start: number, marker: string): number {
  const fenceCharacter = marker[0]!;
  for (let index = start; index < lines.length; index += 1) {
    const candidate = lines[index]!.body.trim();
    if (
      candidate.length >= marker.length &&
      candidate.split("").every((character) => character === fenceCharacter)
    ) {
      return index;
    }
  }
  return lines.length;
}

/**
 * Produces a prefix-stable sequence of visual reveal units. Mutable prose is
 * emitted only at irreversible boundaries; ambiguous Markdown starters and
 * unfinished code/table blocks stay withheld until their classification is safe.
 */
export function parseStreamingReveal(text: string, isComplete = false): StreamingRevealBlock[] {
  return parseStreamingRevealRange(text, isComplete, 0).blocks;
}

interface StreamingRevealRange {
  blocks: StreamingRevealBlock[];
  /** Characters of `text` before the last top-level blank line's end. */
  stableLength: number;
  /** Blocks wholly before `stableLength`; later text cannot change them. */
  stableBlockCount: number;
}

/**
 * Parse `text`, whose first character sits at `baseOffset` in the response.
 * A closed blank line at the top level resets every piece of parser state and
 * no earlier line looks past it, so blocks before it are final.
 */
function parseStreamingRevealRange(
  text: string,
  isComplete: boolean,
  baseOffset: number,
): StreamingRevealRange {
  if (!text) return { blocks: [], stableLength: 0, stableBlockCount: 0 };
  const lines = sourceLines(text, isComplete, baseOffset);
  const blocks: StreamingRevealBlock[] = [];
  let stableLength = 0;
  let stableBlockCount = 0;
  let paragraphStart = -1;
  let paragraph = "";

  const flushParagraph = (closed: boolean, forceFinalRemainder = false) => {
    if (paragraphStart < 0 || !paragraph.trim()) {
      paragraphStart = -1;
      paragraph = "";
      return;
    }
    const units = proseUnits(paragraph, paragraphStart, closed, forceFinalRemainder);
    if (units.length) {
      blocks.push({
        id: `prose-${paragraphStart}`,
        kind: "prose",
        units,
      });
    }
    paragraphStart = -1;
    paragraph = "";
  };

  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index]!;
    const trimmed = line.body.trim();

    const openingFence = /^(`{3,}|~{3,})/u.exec(trimmed)?.[1];
    if (openingFence) {
      flushParagraph(true);
      if (!line.closed && !isComplete) break;
      const marker = openingFence;
      const end = closingFenceIndex(lines, index + 1, marker);
      const closedFence = end < lines.length;
      const closingFenceStable = closedFence && (lines[end]!.closed || isComplete);
      const sourceEnd = closingFenceStable ? end + 1 : lines.length;
      const sourceLinesShown = lines.slice(
        index,
        closingFenceStable ? sourceEnd : closedFence ? end : sourceEnd,
      );
      let source = sourceLinesShown.map((entry) => entry.text).join("");
      let code: Pick<StreamingRevealUnit, "openCode" | "fence"> | undefined;
      if (!closingFenceStable) {
        if (!source.endsWith("\n")) source += "\n";
        source += `${marker}\n`;
      }
      // An indented fence strips its indent from the code lines; leave that
      // rare shape to the Markdown renderer rather than re-implementing it.
      if (line.body.startsWith(marker)) {
        const body = lines
          .slice(index + 1, closedFence ? end : sourceEnd)
          .map((entry) => entry.text)
          .join("");
        const lang = fenceLanguage(trimmed.slice(marker.length));
        const fence = lang ? { code: body, lang } : { code: body };
        code = closingFenceStable ? { fence } : { openCode: fence };
      }
      blocks.push(atomicMarkdownBlock(sourceLinesShown, source, code));
      index = sourceEnd - 1;
      continue;
    }

    if (!trimmed) {
      flushParagraph(true);
      if (line.closed) {
        stableLength = line.start - baseOffset + line.text.length;
        stableBlockCount = blocks.length;
      }
      continue;
    }

    const next = lines[index + 1];
    const firstPipe = line.body.indexOf("|");
    const proseCommittedBeforePipe =
      firstPipe > 0 && proseUnits(line.body.slice(0, firstPipe), line.start, false).length > 0;
    const awaitingTableLookahead =
      trimmed.includes("|") &&
      !proseCommittedBeforePipe &&
      !isComplete &&
      (!next || (!next.closed && POSSIBLE_TABLE_SEPARATOR.test(next.body)));
    if (awaitingTableLookahead) {
      flushParagraph(true);
      break;
    }
    const startsTable =
      trimmed.includes("|") &&
      !proseCommittedBeforePipe &&
      next?.closed === true &&
      TABLE_SEPARATOR.test(next.body) &&
      next.body.includes("|");
    if (startsTable) {
      flushParagraph(true);
      let end = index + 2;
      while (end < lines.length && lines[end]!.body.includes("|") && lines[end]!.body.trim()) {
        end += 1;
      }
      const tableLines = lines.slice(index, end);
      blocks.push(atomicMarkdownBlock(tableLines, tableLines.map((entry) => entry.text).join("")));
      index = end - 1;
      continue;
    }

    if (LIST_LINE.test(line.body)) {
      flushParagraph(true);
      let end = index + 1;
      while (end < lines.length && lines[end]!.body.trim()) end += 1;
      const listLines = lines.slice(index, end);
      blocks.push(atomicMarkdownBlock(listLines, listLines.map((entry) => entry.text).join("")));
      index = end - 1;
      continue;
    }

    if (HEADING_OR_QUOTE.test(line.body)) {
      if (!line.closed) break;
      flushParagraph(true);
      blocks.push(atomicMarkdownBlock([line], line.text));
      continue;
    }

    if (!line.closed && !isComplete && !unambiguousOpenProse(line.body)) {
      flushParagraph(true);
      break;
    }

    if (paragraphStart < 0) paragraphStart = line.start;
    paragraph += line.text;
  }

  flushParagraph(isComplete, isComplete);
  return { blocks, stableLength, stableBlockCount };
}

/**
 * Incremental `parseStreamingReveal` for an append-only stream: blocks before
 * the last top-level blank line are kept, and only the text after it is
 * reparsed, so each delta costs the open tail instead of the whole response.
 * Any non-append change (reset, retry) falls back to a full parse.
 */
export class StreamingRevealParser {
  private stablePrefix = "";
  private stableBlocks: StreamingRevealBlock[] = [];

  parse(text: string, isComplete = false): StreamingRevealBlock[] {
    if (!text.startsWith(this.stablePrefix)) {
      this.stablePrefix = "";
      this.stableBlocks = [];
    }
    const base = this.stablePrefix.length;
    const tail = parseStreamingRevealRange(text.slice(base), isComplete, base);
    const blocks = this.stableBlocks.length ? this.stableBlocks.concat(tail.blocks) : tail.blocks;
    if (tail.stableLength > 0) {
      this.stablePrefix = text.slice(0, base + tail.stableLength);
      this.stableBlocks = blocks.slice(0, this.stableBlocks.length + tail.stableBlockCount);
    }
    return blocks;
  }
}

/**
 * Where the first `count` reveal units end in the response. Units follow the
 * source in order, so the text before this offset is exactly what has been
 * revealed, and it renders as one Markdown document.
 */
export function streamingRevealVisibleEnd(blocks: StreamingRevealBlock[], count: number): number {
  let remaining = count;
  let end = 0;
  for (const block of blocks) {
    for (const unit of block.units) {
      if (remaining <= 0) return end;
      end = unit.end;
      remaining -= 1;
    }
  }
  return end;
}

/** The shortest gap between two releases of new text into the transcript. */
export const STREAMING_REVEAL_RELEASE_MS = 300;
/**
 * The longest a pending tail with no paragraph, item, row, or code-line
 * boundary waits: a lone heading, the last list item, or the sentences of a
 * paragraph still being written.
 */
export const STREAMING_REVEAL_MAX_WAIT_MS = 1_000;

const FENCE_OPENER = /^ {0,3}(`{3,}|~{3,})/u;
const HEADING_LINE = /^ {0,3}#{1,6}(?:\s|$)/u;

function closesFence(line: string, marker: string): boolean {
  const candidate = line.trim();
  return (
    candidate.length >= marker.length &&
    [...candidate].every((character) => character === marker[0])
  );
}

/**
 * Where a boundary scan stopped: the finished lines of `text` it has read and
 * the fence and table state at the end of them. Resuming from it reads only
 * the lines that arrived since.
 */
export interface StreamingRevealBoundaryScan {
  /** The scanned prefix of the text, ending after its last finished line. */
  text: string;
  boundary: number;
  fence: string | null;
  previous: string;
  previousTableRow: boolean;
  tableHeader: boolean;
}

export const INITIAL_STREAMING_REVEAL_BOUNDARY_SCAN: StreamingRevealBoundaryScan = {
  text: "",
  boundary: 0,
  fence: null,
  previous: "",
  previousTableRow: false,
  tableHeader: false,
};

/**
 * Continues `scan` over the lines of `text` that finished since it stopped, or
 * starts over when `text` does not extend what it read. `boundary` is the
 * same as `lastStreamingRevealBoundary(text)`.
 */
export function scanStreamingRevealBoundary(
  scan: StreamingRevealBoundaryScan,
  text: string,
): { scan: StreamingRevealBoundaryScan; boundary: number } {
  const start = text.startsWith(scan.text) ? scan : INITIAL_STREAMING_REVEAL_BOUNDARY_SCAN;
  let { boundary, fence, previous, previousTableRow, tableHeader } = start;
  let offset = start.text.length;
  for (
    let newline = text.indexOf("\n", offset);
    newline >= 0;
    newline = text.indexOf("\n", offset)
  ) {
    const line = text.slice(offset, newline);
    const end = newline + 1;
    const trimmed = line.trim();
    if (fence) {
      // Every finished code line grows the open block; the closing fence ends it.
      if (closesFence(line, fence)) fence = null;
      boundary = end;
      previous = trimmed;
    } else if (FENCE_OPENER.test(line)) {
      // The opener waits for its first line of code.
      fence = FENCE_OPENER.exec(line)![1]!;
      previous = trimmed;
    } else if (!trimmed) {
      if (previous && !HEADING_LINE.test(previous)) boundary = end;
      previousTableRow = false;
      tableHeader = false;
    } else {
      // Each item joins once the next one starts.
      if (LIST_LINE.test(line) && previous && !HEADING_LINE.test(previous)) boundary = offset;
      const tableRow = trimmed.includes("|");
      // A table joins with its first body row, then grows a row at a time.
      if (tableRow && previousTableRow && tableHeader) boundary = end;
      if (tableRow && previousTableRow && TABLE_SEPARATOR.test(line)) tableHeader = true;
      if (!tableRow) tableHeader = false;
      previousTableRow = tableRow;
      previous = trimmed;
    }
    offset = end;
  }
  const next: StreamingRevealBoundaryScan =
    offset === start.text.length
      ? start
      : { text: text.slice(0, offset), boundary, fence, previous, previousTableRow, tableHeader };
  // The next item's first word is enough to know the previous item ended.
  const partial = text.slice(offset);
  const nextItem = !fence && /^[\s]*(?:[-*+]|\d+[.)])\s+[^\s*_-]/u.test(partial);
  return {
    scan: next,
    boundary: nextItem && previous && !HEADING_LINE.test(previous) ? offset : boundary,
  };
}

/**
 * The end of the last place in `text` where a whole block has arrived: a
 * paragraph's closing blank line (a heading waits for its first paragraph),
 * the start of the next list item, the end of a table row, or a finished line
 * of code. Apart from a new item's first word, only whole lines decide.
 */
export function lastStreamingRevealBoundary(text: string): number {
  return scanStreamingRevealBoundary(INITIAL_STREAMING_REVEAL_BOUNDARY_SCAN, text).boundary;
}

export interface StreamingRevealGate {
  /** The released prefix; the parser sees only this. */
  text: string;
  releasedAt: number | null;
  /** When the oldest unreleased text arrived, or null when nothing waits. */
  waitingSince: number | null;
  /** Where the boundary scan stopped, so the next release reads only new lines. */
  scan: StreamingRevealBoundaryScan;
  /**
   * The end of the text the deadline released without a boundary. It shows as
   * written, unfinished, rather than waiting on the parser for a block end.
   */
  flushed: number;
}

export interface StreamingRevealGateInput {
  content: string;
  /** The turn ended: everything shows now and the reply hands over. */
  complete: boolean;
  /**
   * The text can no longer grow because a tool step closed it. Its end counts
   * as a boundary, so the rest joins at the next release rather than at once.
   */
  closed?: boolean;
  reducedMotion: boolean;
}

export const INITIAL_STREAMING_REVEAL_GATE: StreamingRevealGate = {
  text: "",
  releasedAt: null,
  waitingSince: null,
  scan: INITIAL_STREAMING_REVEAL_BOUNDARY_SCAN,
  flushed: 0,
};

/**
 * One step of the release gate. New text joins the transcript only at whole
 * block boundaries and at most once per `STREAMING_REVEAL_RELEASE_MS`; a tail
 * without a boundary is released after `STREAMING_REVEAL_MAX_WAIT_MS`. The end
 * of the turn releases everything at once; reduced motion releases everything
 * too, but still at most once per `STREAMING_REVEAL_RELEASE_MS`. `nextAt` is when
 * calling again can release more, or null when nothing is waiting. Boundaries
 * are only looked for once a release is allowed, and the scan resumes where
 * the last one stopped.
 */
export function advanceStreamingRevealGate(
  gate: StreamingRevealGate,
  { content, complete, closed = false, reducedMotion }: StreamingRevealGateInput,
  now: number,
): { gate: StreamingRevealGate; nextAt: number | null } {
  const current = content.startsWith(gate.text)
    ? gate
    : { ...INITIAL_STREAMING_REVEAL_GATE, scan: gate.scan };
  const released = current.text.length;
  if (released === content.length) {
    const settled = current.waitingSince === null ? current : { ...current, waitingSince: null };
    return { gate: settled, nextAt: null };
  }
  if (complete) {
    return {
      gate: { ...current, text: content, releasedAt: now, waitingSince: null },
      nextAt: null,
    };
  }
  const waitingSince = current.waitingSince ?? now;
  const earliest =
    current.releasedAt === null ? now : current.releasedAt + STREAMING_REVEAL_RELEASE_MS;
  // Reduced motion skips block boundaries and shows all the text, but keeps the
  // release cadence so a fast stream does not re-parse markdown on every token.
  if (reducedMotion && now >= earliest) {
    return {
      gate: { ...current, text: content, releasedAt: now, waitingSince: null },
      nextAt: null,
    };
  }
  if (now < earliest) {
    const waiting = waitingSince === current.waitingSince ? current : { ...current, waitingSince };
    return { gate: waiting, nextAt: earliest };
  }
  const { scan, boundary: found } = closed
    ? { scan: current.scan, boundary: content.length }
    : scanStreamingRevealBoundary(current.scan, content);
  const due = waitingSince + STREAMING_REVEAL_MAX_WAIT_MS;
  const flush = found <= released && now >= due;
  const boundary = found > released ? found : flush ? content.length : released;
  if (boundary === released) {
    return { gate: { ...current, waitingSince, scan }, nextAt: Math.max(earliest, due) };
  }
  const tail = boundary < content.length ? now : null;
  return {
    gate: {
      text: content.slice(0, boundary),
      releasedAt: now,
      waitingSince: tail,
      scan,
      flushed: flush ? boundary : current.flushed,
    },
    nextAt: tail === null ? null : now + STREAMING_REVEAL_MAX_WAIT_MS,
  };
}

export function streamingRevealHandoffDelay(reduceMotion: boolean): number {
  return reduceMotion ? 0 : STREAMING_REVEAL_HANDOFF_MS;
}

export interface MarkdownLooseList {
  readonly ordered: boolean;
  readonly start: number;
  readonly items: readonly MarkdownBlock[];
}

export interface MarkdownBlock {
  readonly key: string;
  readonly start: number;
  readonly text: string;
  readonly committed: boolean;
  readonly looseList?: MarkdownLooseList;
}

const LINK_REFERENCE_DEFINITION = /^[ ]{0,3}\[[^\]]+\]:/mu;
const FENCE_OPEN_RE = /^ {0,3}(`{3,}|~{3,})(.*)$/u;
const FENCE_CLOSE_RE = /^ {0,3}(`{3,}|~{3,})[ \t]*$/u;
const MATH_BLOCK_START_RE = /^ {0,3}\$\$/u;
const RAW_HTML_BLOCK_START_RE =
  /^ {0,3}(<!--|<pre(?:\s|>|$)|<script(?:\s|>|$)|<style(?:\s|>|$)|<textarea(?:\s|>|$))/iu;
const THEMATIC_BREAK_RE = /^ {0,3}(?:\*(?:[ \t]*\*){2,}|-(?:[ \t]*-){2,}|_(?:[ \t]*_){2,})[ \t]*$/u;
const LIST_ITEM_LINE_RE = /^ {0,3}(?:[-*+]|\d{1,9}[.)])(?:[ \t]|$)/u;
const PARTIAL_ORDERED_LIST_PREFIX_RE = /^ {0,3}\d{1,9}$/u;
const INDENTED_CONTINUATION_RE = /^(?: {2,}|\t)/u;
const INDENTED_CODE_LINE_RE = /^(?: {4}|\t)/u;
const LOOSE_LIST_ITEM_OPEN_RE = /^( {0,3})([-*+]|\d{1,9}[.)])( {1,4})(\S.*)$/u;
const GFM_TASK_ITEM_RE = /^\[[ xX]\](?:[ \t]|$)/u;

function rawHtmlClosesOnSameLine(tag: string, body: string): boolean {
  const lower = tag.toLowerCase();
  if (lower === "<!--") return body.includes("-->");
  return body.toLowerCase().includes(`</${lower.slice(1)}>`);
}

function countLeadingSpaces(line: string): number {
  let count = 0;
  while (count < line.length && line[count] === " ") count += 1;
  return count;
}

/** CommonMark blank lines consist solely of ASCII spaces and tabs (not U+00A0 NBSP). */
function isAsciiBlankLine(line: string): boolean {
  for (let i = 0; i < line.length; i += 1) {
    const ch = line.charCodeAt(i);
    if (ch !== 0x20 && ch !== 0x09) return false;
  }
  return true;
}

function opensFence(line: string): { char: string; length: number } | null {
  const match = FENCE_OPEN_RE.exec(line);
  if (!match) return null;
  const marker = match[1]!;
  const rest = match[2]!;
  if (marker[0] === "`" && rest.includes("`")) return null;
  return { char: marker[0]!, length: marker.length };
}

function closesMarkdownFence(line: string, fence: { char: string; length: number }): boolean {
  const closeMatch = FENCE_CLOSE_RE.exec(line);
  if (!closeMatch) return false;
  const marker = closeMatch[1]!;
  return marker[0] === fence.char && marker.length >= fence.length;
}

/**
 * Splits a single top-level loose list block into memoizable `<li>` item blocks
 * when CommonMark/GFM output parity is 100% guaranteed (same delimiter, at least
 * two items separated by a blank line, space-only indentation, no GFM task items,
 * no under-indented lazy continuations, no unclosed raw HTML, no indented link
 * reference definitions). Returns `undefined` to fall back to rendering the list
 * as one normal block while keeping surrounding blocks split.
 */
function trySplitLooseList(
  blockText: string,
  blockStart: number,
  blockCommitted: boolean,
): MarkdownLooseList | undefined {
  if (blockText.includes("\t")) return undefined;

  let ordered = false;
  let start = 1;
  let delimiter = "";
  let hasInterItemBlankLine = false;
  let sawBlankSinceLastContent = false;
  let sawClosedBlankSinceLastContent = false;
  let currentWidth = 0;
  let fence: { char: string; length: number } | null = null;
  let inMathBlock = false;

  const items: Array<{ start: number; lines: string[]; lastNonBlankLen: number }> = [];

  let offset = 0;
  while (offset < blockText.length) {
    const newline = blockText.indexOf("\n", offset);
    const closed = newline >= 0;
    const lineEnd = closed ? newline + 1 : blockText.length;
    const rawBodyEnd = closed ? newline : blockText.length;
    const bodyEnd =
      rawBodyEnd > offset && blockText[rawBodyEnd - 1] === "\r" ? rawBodyEnd - 1 : rawBodyEnd;
    const body = blockText.slice(offset, bodyEnd);
    const blank = isAsciiBlankLine(body);
    const current = items[items.length - 1];

    if (fence) {
      if (!current) return undefined;
      if (blank) {
        current.lines.push("");
        offset = lineEnd;
        continue;
      }
      if (countLeadingSpaces(body) < currentWidth) return undefined;
      const dedented = body.slice(currentWidth);
      current.lines.push(dedented);
      current.lastNonBlankLen = current.lines.length;
      if (closesMarkdownFence(dedented, fence)) fence = null;
      offset = lineEnd;
      continue;
    }

    if (inMathBlock) {
      if (!current) return undefined;
      if (blank) {
        current.lines.push("");
        offset = lineEnd;
        continue;
      }
      if (countLeadingSpaces(body) < currentWidth) return undefined;
      const dedented = body.slice(currentWidth);
      current.lines.push(dedented);
      current.lastNonBlankLen = current.lines.length;
      if (dedented.trim().includes("$$")) inMathBlock = false;
      offset = lineEnd;
      continue;
    }

    if (blank) {
      if (current) {
        sawBlankSinceLastContent = true;
        if (closed) sawClosedBlankSinceLastContent = true;
        current.lines.push("");
      }
      offset = lineEnd;
      continue;
    }

    if (current && countLeadingSpaces(body) >= currentWidth) {
      const dedented = body.slice(currentWidth);
      const rawHtml = RAW_HTML_BLOCK_START_RE.exec(dedented)?.[1];
      if (rawHtml && !rawHtmlClosesOnSameLine(rawHtml, dedented)) return undefined;
      if (dedented.includes("]:") && LINK_REFERENCE_DEFINITION.test(dedented)) return undefined;
      current.lines.push(dedented);
      current.lastNonBlankLen = current.lines.length;
      sawBlankSinceLastContent = false;
      sawClosedBlankSinceLastContent = false;
      const nextFence = opensFence(dedented);
      if (nextFence) {
        fence = nextFence;
      } else if (MATH_BLOCK_START_RE.test(dedented) && !dedented.trim().slice(2).includes("$$")) {
        inMathBlock = true;
      }
      offset = lineEnd;
      continue;
    }

    if (THEMATIC_BREAK_RE.test(body)) return undefined;
    const match = LOOSE_LIST_ITEM_OPEN_RE.exec(body);
    if (!match) return undefined;

    const indent = match[1]!;
    const marker = match[2]!;
    const gap = match[3]!;
    const rest = match[4]!;
    if (GFM_TASK_ITEM_RE.test(rest)) return undefined;
    const rawHtml = RAW_HTML_BLOCK_START_RE.exec(rest)?.[1];
    if (rawHtml && !rawHtmlClosesOnSameLine(rawHtml, rest)) return undefined;
    if (rest.includes("]:") && LINK_REFERENCE_DEFINITION.test(rest)) return undefined;

    const itemOrdered = marker.length > 1;
    const itemDelimiter = marker[marker.length - 1]!;
    if (items.length === 0) {
      ordered = itemOrdered;
      delimiter = itemDelimiter;
      start = itemOrdered ? Number(marker.slice(0, -1)) : 1;
    } else {
      if (itemOrdered !== ordered || itemDelimiter !== delimiter) return undefined;
      if (sawBlankSinceLastContent) hasInterItemBlankLine = true;
    }

    currentWidth = indent.length + marker.length + gap.length;
    items.push({ start: blockStart + offset, lines: [rest], lastNonBlankLen: 1 });
    sawBlankSinceLastContent = false;
    sawClosedBlankSinceLastContent = false;

    const nextFence = opensFence(rest);
    if (nextFence) {
      fence = nextFence;
    } else if (MATH_BLOCK_START_RE.test(rest) && !rest.trim().slice(2).includes("$$")) {
      inMathBlock = true;
    }
    offset = lineEnd;
  }

  if (items.length < 2 || !hasInterItemBlankLine) return undefined;

  const trailingOpenBlock = fence !== null || inMathBlock;
  const trailingItemClosed = sawClosedBlankSinceLastContent && !trailingOpenBlock;
  const builtItems: MarkdownBlock[] = items.map((item, index) => {
    const isLast = index === items.length - 1;
    const lines =
      isLast && trailingOpenBlock ? item.lines : item.lines.slice(0, item.lastNonBlankLen);
    return {
      key: `item:${item.start}`,
      start: item.start,
      text: lines.join("\n"),
      committed: blockCommitted || !isLast || trailingItemClosed,
    };
  });

  return { ordered, start, items: builtItems };
}

function buildMarkdownBlock(
  start: number,
  text: string,
  committed: boolean,
  containsList: boolean,
): MarkdownBlock {
  const looseList = containsList ? trySplitLooseList(text, start, committed) : undefined;
  return looseList
    ? { key: `block:${start}`, start, text, committed, looseList }
    : { key: `block:${start}`, start, text, committed };
}

interface MarkdownBlockScan {
  blocks: MarkdownBlock[];
  commitCount: number;
  commitEnd: number;
  fallback: boolean;
}

function scanMarkdownBlocks(text: string, baseOffset: number): MarkdownBlockScan {
  if (!text) return { blocks: [], commitCount: 0, commitEnd: baseOffset, fallback: false };

  const blocks: MarkdownBlock[] = [];
  let commitCount = 0;
  let commitEnd = baseOffset;

  let blockStart = 0;
  let pendingSplitEnd = -1;
  let hasContentInBlock = false;
  let blockContainsList = false;
  let blockContainsIndentedCode = false;
  let fence: { char: string; length: number } | null = null;
  let inMathBlock = false;

  let offset = 0;
  while (offset < text.length) {
    const newline = text.indexOf("\n", offset);
    const closed = newline >= 0;
    const lineEnd = closed ? newline + 1 : text.length;
    const rawBodyEnd = closed ? newline : text.length;
    const bodyEnd =
      rawBodyEnd > offset && text[rawBodyEnd - 1] === "\r" ? rawBodyEnd - 1 : rawBodyEnd;
    const body = text.slice(offset, bodyEnd);
    const blank = isAsciiBlankLine(body);
    const trimmed = blank ? "" : body.trim();

    if (fence) {
      if (closesMarkdownFence(body, fence)) {
        fence = null;
      }
      offset = lineEnd;
      continue;
    }

    if (inMathBlock) {
      if (trimmed.includes("$$")) {
        inMathBlock = false;
      }
      offset = lineEnd;
      continue;
    }

    if (blank) {
      if (closed && hasContentInBlock && pendingSplitEnd < 0) {
        pendingSplitEnd = lineEnd;
      }
      offset = lineEnd;
      continue;
    }

    // Only treat a bullet-shaped thematic break (e.g. `* **` or `- --`) as a
    // confirmed divider once its line is closed; while streaming an unclosed
    // line like `* **Bold**`, `* **` can still become a bold bullet item.
    const isConfirmedThematicBreak = closed && THEMATIC_BREAK_RE.test(body);

    if (pendingSplitEnd >= 0) {
      const isListContinuation =
        blockContainsList &&
        (INDENTED_CONTINUATION_RE.test(body) ||
          (!isConfirmedThematicBreak && LIST_ITEM_LINE_RE.test(body)));
      const isIndentedCodeContinuation =
        blockContainsIndentedCode && INDENTED_CODE_LINE_RE.test(body);
      if (isListContinuation || isIndentedCodeContinuation) {
        // Keep loose-list / indented-code continuations merged in the same block
        // instead of aborting block splitting for the rest of the document.
        pendingSplitEnd = -1;
      } else {
        const mayGrowIntoContinuation =
          !closed && blockContainsList && PARTIAL_ORDERED_LIST_PREFIX_RE.test(body);
        const start = baseOffset + blockStart;
        const blockCommitted = !mayGrowIntoContinuation;
        blocks.push(
          buildMarkdownBlock(
            start,
            text.slice(blockStart, pendingSplitEnd),
            blockCommitted,
            blockContainsList,
          ),
        );
        if (blockCommitted) {
          commitCount = blocks.length;
          commitEnd = baseOffset + pendingSplitEnd;
        }

        blockStart = pendingSplitEnd;
        pendingSplitEnd = -1;
        hasContentInBlock = false;
        blockContainsList = false;
        blockContainsIndentedCode = false;
      }
    }

    hasContentInBlock = true;

    const rawHtml = RAW_HTML_BLOCK_START_RE.exec(body)?.[1];
    if (rawHtml && !rawHtmlClosesOnSameLine(rawHtml, body)) {
      return { blocks: [], commitCount: 0, commitEnd: baseOffset, fallback: true };
    }

    const fenceOpen = opensFence(body);
    if (fenceOpen) {
      fence = fenceOpen;
      offset = lineEnd;
      continue;
    }

    if (MATH_BLOCK_START_RE.test(body)) {
      if (!trimmed.slice(2).includes("$$")) {
        inMathBlock = true;
      }
      offset = lineEnd;
      continue;
    }

    if (!isConfirmedThematicBreak && LIST_ITEM_LINE_RE.test(body)) {
      blockContainsList = true;
    }
    if (INDENTED_CODE_LINE_RE.test(body)) {
      blockContainsIndentedCode = true;
    }

    offset = lineEnd;
  }

  if (hasContentInBlock) {
    const start = baseOffset + blockStart;
    const end = pendingSplitEnd >= 0 ? pendingSplitEnd : text.length;
    const trailingCommitted =
      pendingSplitEnd >= 0 && !blockContainsList && !blockContainsIndentedCode;
    blocks.push(
      buildMarkdownBlock(start, text.slice(blockStart, end), trailingCommitted, blockContainsList),
    );
  }

  return { blocks, commitCount, commitEnd, fallback: false };
}

function hasCrossBlockReferenceOrFootnote(content: string): boolean {
  if (content.includes("[^")) return true;
  if (content.includes("]:") && LINK_REFERENCE_DEFINITION.test(content)) return true;
  return false;
}

/**
 * Splits top-level Markdown blocks at closed blank lines whenever the content
 * has no cross-block constructs (link reference definitions, footnotes, or
 * unclosed raw HTML). Loose lists and multi-paragraph indented code stay intact
 * as single blocks (with safe loose lists exposing per-item blocks) while
 * surrounding blocks continue splitting normally. Returns `null` when callers
 * must fall back to single-document parsing.
 */
export function splitMarkdownBlocks(content: string): MarkdownBlock[] | null {
  if (!content) return [];
  if (hasCrossBlockReferenceOrFootnote(content)) return null;
  const result = scanMarkdownBlocks(content, 0);
  return result.fallback ? null : result.blocks;
}

/**
 * Incremental version of `splitMarkdownBlocks` for streaming Markdown:
 * committed blocks before the last confirmed safe boundary are preserved by
 * reference, so only the open tail is scanned per release.
 */
export class IncrementalMarkdownBlockSplitter {
  private committedPrefix = "";
  private committedBlocks: MarkdownBlock[] = [];
  private fallbackPrefix: string | null = null;
  private checkedRefPrefix = "";
  private previousTailLooseList: {
    blockKey: string;
    items: readonly MarkdownBlock[];
  } | null = null;

  parse(content: string): MarkdownBlock[] | null {
    if (!content) {
      this.committedPrefix = "";
      this.committedBlocks = [];
      this.fallbackPrefix = null;
      this.checkedRefPrefix = "";
      this.previousTailLooseList = null;
      return [];
    }
    if (this.fallbackPrefix !== null && content.startsWith(this.fallbackPrefix)) {
      return null;
    }
    this.fallbackPrefix = null;

    const isAppend = this.checkedRefPrefix.length > 0 && content.startsWith(this.checkedRefPrefix);
    if (!isAppend) {
      this.checkedRefPrefix = "";
    }
    if (!content.startsWith(this.committedPrefix)) {
      this.committedPrefix = "";
      this.committedBlocks = [];
      this.previousTailLooseList = null;
    }

    // Check only the newly appended suffix (overlapping the previous line start)
    // for link reference definitions or footnotes.
    if (!isAppend) {
      if (hasCrossBlockReferenceOrFootnote(content)) {
        this.committedPrefix = "";
        this.committedBlocks = [];
        this.fallbackPrefix = content;
        this.checkedRefPrefix = "";
        this.previousTailLooseList = null;
        return null;
      }
    } else if (content.length > this.checkedRefPrefix.length) {
      const checkedLength = this.checkedRefPrefix.length;
      const footnoteStart = Math.max(0, checkedLength - 1);
      const prevNewline = content.lastIndexOf("\n", checkedLength - 1);
      const lineStart = prevNewline >= 0 ? prevNewline + 1 : 0;
      const suffix = content.slice(Math.min(footnoteStart, lineStart));
      if (hasCrossBlockReferenceOrFootnote(suffix)) {
        this.committedPrefix = "";
        this.committedBlocks = [];
        this.fallbackPrefix = content;
        this.checkedRefPrefix = "";
        this.previousTailLooseList = null;
        return null;
      }
    }
    this.checkedRefPrefix = content;

    const base = this.committedPrefix.length;
    const tail = scanMarkdownBlocks(content.slice(base), base);
    if (tail.fallback) {
      this.committedPrefix = "";
      this.committedBlocks = [];
      this.fallbackPrefix = content;
      this.checkedRefPrefix = "";
      this.previousTailLooseList = null;
      return null;
    }

    // Preserve committed item object identity inside an open growing loose list.
    const lastTailIndex = tail.blocks.length - 1;
    const lastTail = lastTailIndex >= 0 ? tail.blocks[lastTailIndex] : undefined;
    if (lastTail?.looseList && !lastTail.committed) {
      const prev = this.previousTailLooseList;
      let items = lastTail.looseList.items;
      if (prev && prev.blockKey === lastTail.key) {
        let reusedAny = false;
        const nextItems = items.map((item, idx) => {
          const prior = prev.items[idx];
          if (
            prior &&
            prior.committed &&
            item.committed &&
            prior.key === item.key &&
            prior.text === item.text
          ) {
            reusedAny = true;
            return prior;
          }
          return item;
        });
        if (reusedAny) {
          items = nextItems;
          tail.blocks[lastTailIndex] = {
            ...lastTail,
            looseList: { ...lastTail.looseList, items },
          };
        }
      }
      this.previousTailLooseList = { blockKey: lastTail.key, items };
    } else {
      this.previousTailLooseList = null;
    }

    const blocks = this.committedBlocks.length
      ? this.committedBlocks.concat(tail.blocks)
      : tail.blocks;
    if (tail.commitCount > 0) {
      this.committedPrefix = content.slice(0, tail.commitEnd);
      this.committedBlocks = blocks.slice(0, this.committedBlocks.length + tail.commitCount);
    }
    return blocks;
  }
}
