export type TerminalLinkKind = "url" | "path";

export interface TerminalLinkMatch {
  kind: TerminalLinkKind;
  text: string;
  start: number;
  end: number;
}

export interface TerminalBufferLineLike {
  readonly isWrapped?: boolean;
  translateToString(trimRight?: boolean): string;
}

export interface WrappedTerminalLinkLineSegment {
  bufferLineNumber: number;
  text: string;
  startIndex: number;
  endIndex: number;
}

export interface WrappedTerminalLinkLine {
  text: string;
  segments: ReadonlyArray<WrappedTerminalLinkLineSegment>;
}

const URL_PATTERN = /https?:\/\/[^\s"'`<>]+/giu;
const FILE_PATH_PATTERN =
  /(?:~\/|\.{1,2}\/|\/|[A-Za-z]:[\\/]|\\\\)[^\s"'`<>]+|(?<![A-Za-z0-9._-])[A-Za-z0-9._-]+(?:\/[A-Za-z0-9._-]+)+(?::\d+){0,2}/g;
const FILE_PATH_AT_INDEX_PATTERN =
  /(?:~\/|\.{1,2}\/|\/|[A-Za-z]:[\\/]|\\\\)[^\s"'`<>]+|[A-Za-z0-9._-]+(?:\/[A-Za-z0-9._-]+)+(?::\d+){0,2}/y;
const EMPTY_MATCHES: ReadonlyArray<TerminalLinkMatch> = [];

function isTrailingPunctuation(code: number): boolean {
  return (
    code === 46 /* . */ ||
    code === 44 /* , */ ||
    code === 59 /* ; */ ||
    code === 33 /* ! */ ||
    code === 63 /* ? */
  );
}

function isRelativePathChar(code: number): boolean {
  return (
    (code >= 97 && code <= 122) || // a-z
    (code >= 65 && code <= 90) || // A-Z
    (code >= 48 && code <= 57) || // 0-9
    code === 46 || // .
    code === 95 || // _
    code === 45 // -
  );
}

function trimUnbalancedClose(
  value: string,
  end: number,
  openCode: number,
  closeCode: number,
): number {
  if (end === 0 || value.charCodeAt(end - 1) !== closeCode) return end;

  let opens = 0;
  let closes = 0;
  for (let index = 0; index < end; index += 1) {
    const code = value.charCodeAt(index);
    if (code === openCode) opens += 1;
    else if (code === closeCode) closes += 1;
  }

  let trimmedEnd = end;
  while (trimmedEnd > 0 && closes > opens && value.charCodeAt(trimmedEnd - 1) === closeCode) {
    trimmedEnd -= 1;
    closes -= 1;
  }
  return trimmedEnd;
}

function trimClosingDelimiters(value: string): string {
  let end = value.length;
  while (end > 0 && isTrailingPunctuation(value.charCodeAt(end - 1))) {
    end -= 1;
  }
  if (end === 0) return "";

  end = trimUnbalancedClose(value, end, 40 /* ( */, 41 /* ) */);
  end = trimUnbalancedClose(value, end, 91 /* [ */, 93 /* ] */);
  end = trimUnbalancedClose(value, end, 123 /* { */, 125 /* } */);
  return end === value.length ? value : value.slice(0, end);
}

function appendMatchIfValid(
  raw: string,
  start: number,
  kind: TerminalLinkKind,
  existing: ReadonlyArray<TerminalLinkMatch>,
  matches: TerminalLinkMatch[],
  existingCursor: { index: number },
): void {
  if (start < 0 || raw.length === 0) return;

  const trimmed = trimClosingDelimiters(raw);
  if (trimmed.length === 0) return;
  if (kind === "path" && isTerminalUrl(trimmed)) return;

  const end = start + trimmed.length;
  const previousMatch = matches[matches.length - 1];
  if (previousMatch && start < previousMatch.end) return;

  while (existingCursor.index < existing.length && existing[existingCursor.index]!.end <= start) {
    existingCursor.index += 1;
  }
  const nextExisting = existing[existingCursor.index];
  if (nextExisting && nextExisting.start < end) return;

  matches.push({
    kind,
    text: trimmed,
    start,
    end,
  });
}

function collectUrlMatches(line: string): TerminalLinkMatch[] {
  if (!line.includes("://")) return [];
  const matches: TerminalLinkMatch[] = [];
  const existingCursor = { index: 0 };
  URL_PATTERN.lastIndex = 0;

  let rawMatch: RegExpExecArray | null;
  while ((rawMatch = URL_PATTERN.exec(line)) !== null) {
    appendMatchIfValid(rawMatch[0], rawMatch.index, "url", EMPTY_MATCHES, matches, existingCursor);
  }

  return matches;
}

function collectPathMatches(
  line: string,
  existing: ReadonlyArray<TerminalLinkMatch>,
): TerminalLinkMatch[] {
  if (!line.includes("/") && !line.includes("\\")) return [];
  const matches: TerminalLinkMatch[] = [];
  const existingCursor = { index: 0 };
  const length = line.length;
  let position = 0;

  while (position < length) {
    let rawMatch: RegExpExecArray | null;
    if (
      position > 0 &&
      isRelativePathChar(line.charCodeAt(position - 1)) &&
      isRelativePathChar(line.charCodeAt(position))
    ) {
      // A previous relative path ending in :line[:col] leaves a digit immediately
      // before the next token. Check only that boundary with a sticky regex so
      // exact matching parity holds without reintroducing O(N^2) retries.
      FILE_PATH_AT_INDEX_PATTERN.lastIndex = position;
      rawMatch = FILE_PATH_AT_INDEX_PATTERN.exec(line);
      if (!rawMatch) {
        FILE_PATH_PATTERN.lastIndex = position + 1;
        rawMatch = FILE_PATH_PATTERN.exec(line);
        if (!rawMatch) break;
      }
    } else {
      FILE_PATH_PATTERN.lastIndex = position;
      rawMatch = FILE_PATH_PATTERN.exec(line);
      if (!rawMatch) break;
    }

    appendMatchIfValid(rawMatch[0], rawMatch.index, "path", existing, matches, existingCursor);
    position = rawMatch.index + rawMatch[0].length;
  }

  return matches;
}

function mergeSortedMatches(
  left: TerminalLinkMatch[],
  right: TerminalLinkMatch[],
): TerminalLinkMatch[] {
  if (left.length === 0) return right;
  if (right.length === 0) return left;

  const merged: TerminalLinkMatch[] = [];
  let leftIndex = 0;
  let rightIndex = 0;
  while (leftIndex < left.length && rightIndex < right.length) {
    if (left[leftIndex]!.start <= right[rightIndex]!.start) {
      merged.push(left[leftIndex]!);
      leftIndex += 1;
    } else {
      merged.push(right[rightIndex]!);
      rightIndex += 1;
    }
  }
  while (leftIndex < left.length) {
    merged.push(left[leftIndex]!);
    leftIndex += 1;
  }
  while (rightIndex < right.length) {
    merged.push(right[rightIndex]!);
    rightIndex += 1;
  }
  return merged;
}

export function extractTerminalLinks(line: string): TerminalLinkMatch[] {
  const urlMatches = collectUrlMatches(line);
  const pathMatches = collectPathMatches(line, urlMatches);
  return mergeSortedMatches(urlMatches, pathMatches);
}

export function isTerminalUrl(value: string): boolean {
  return /^https?:\/\//iu.test(value);
}

export function collectWrappedTerminalLinkLine(
  bufferLineNumber: number,
  getLine: (bufferLineIndex: number) => TerminalBufferLineLike | null | undefined,
): WrappedTerminalLinkLine | null {
  const anchorLine = getLine(bufferLineNumber - 1);
  if (!anchorLine) return null;

  let startBufferLineNumber = bufferLineNumber;
  let startLine = anchorLine;

  while (startBufferLineNumber > 1 && startLine.isWrapped) {
    const previousLine = getLine(startBufferLineNumber - 2);
    if (!previousLine) return null;
    startBufferLineNumber -= 1;
    startLine = previousLine;
  }

  const segments: WrappedTerminalLinkLineSegment[] = [];
  let nextStartIndex = 0;
  let currentBufferLineNumber = startBufferLineNumber;

  while (true) {
    const currentLine = getLine(currentBufferLineNumber - 1);
    if (!currentLine) break;

    const nextLine = getLine(currentBufferLineNumber);
    const hasWrappedContinuation = nextLine?.isWrapped === true;
    const text = currentLine.translateToString(!hasWrappedContinuation);

    segments.push({
      bufferLineNumber: currentBufferLineNumber,
      text,
      startIndex: nextStartIndex,
      endIndex: nextStartIndex + text.length,
    });
    nextStartIndex += text.length;

    if (!hasWrappedContinuation) break;
    currentBufferLineNumber += 1;
  }

  return {
    text: segments.map((segment) => segment.text).join(""),
    segments,
  };
}
