// Pure edit matching, fuzzy/CRLF-preserving replacement, compact diff preview,
// and per-canonical-path mutation serialization for workspace file mutations.

export interface EditHunk {
  readonly old_string: string;
  readonly new_string: string;
  readonly replace_all?: boolean;
}

interface TextReplacement {
  readonly matchIndex: number;
  readonly matchLength: number;
  readonly newText: string;
}

/** Case-fold queue keys on case-insensitive OSes so path aliases serialize together. */
function mutationQueueKey(canonicalPath: string): string {
  return process.platform === "win32" || process.platform === "darwin"
    ? canonicalPath.toLowerCase()
    : canonicalPath;
}

const fileMutationTails = new Map<string, Promise<void>>();

/**
 * Serializes concurrent file mutations targeting the same canonical path.
 * Waiters observe `signal` while queued (aborting immediately without running
 * `operation`), while an already-started operation keeps the queue locked
 * until its commit settles so no concurrent reader observes a half-committed file.
 */
export async function withCanonicalFileMutationQueue<T>(
  canonicalPath: string,
  signal: AbortSignal | undefined,
  operation: () => Promise<T>,
): Promise<T> {
  if (signal?.aborted) {
    throw signal.reason instanceof Error ? signal.reason : new Error("File mutation cancelled.");
  }
  const key = mutationQueueKey(canonicalPath);
  const previous = fileMutationTails.get(key);
  let release!: () => void;
  const current = new Promise<void>((resolve) => {
    release = resolve;
  });
  const tail = (previous ?? Promise.resolve()).then(() => current);
  fileMutationTails.set(key, tail);
  void tail.finally(() => {
    if (fileMutationTails.get(key) === tail) {
      fileMutationTails.delete(key);
    }
  });

  try {
    if (previous) {
      await new Promise<void>((resolve, reject) => {
        if (signal?.aborted) {
          reject(
            signal.reason instanceof Error ? signal.reason : new Error("File mutation cancelled."),
          );
          return;
        }
        const onAbort = () => {
          reject(
            signal?.reason instanceof Error ? signal.reason : new Error("File mutation cancelled."),
          );
        };
        signal?.addEventListener("abort", onAbort, { once: true });
        void previous.then(() => {
          signal?.removeEventListener("abort", onAbort);
          resolve();
        });
      });
    }
    if (signal?.aborted) {
      throw signal.reason instanceof Error ? signal.reason : new Error("File mutation cancelled.");
    }
    return await operation();
  } finally {
    release();
  }
}

export function normalizeToLF(text: string): string {
  return text.replace(/\r\n/gu, "\n").replace(/\r/gu, "\n");
}

/**
 * Progressive fuzzy normalization matching Pi's edit matcher:
 * NFKC, per-line trimEnd(), smart quotes -> ASCII, Unicode dashes -> '-',
 * and Unicode whitespace -> regular space.
 */
export function normalizeForFuzzyMatch(text: string): string {
  return text
    .normalize("NFKC")
    .split("\n")
    .map((line) => line.trimEnd())
    .join("\n")
    .replace(/[\u2018\u2019\u201A\u201B]/gu, "'")
    .replace(/[\u201C\u201D\u201E\u201F]/gu, '"')
    .replace(/[\u2010\u2011\u2012\u2013\u2014\u2015\u2212]/gu, "-")
    .replace(/[\u00A0\u2002-\u200A\u202F\u205F\u3000]/gu, " ");
}

function getLineEndingAt(content: string, offset: number): "\r\n" | "\n" | "\r" {
  let lineFeed = content.indexOf("\n", offset);
  if (lineFeed === -1) lineFeed = content.lastIndexOf("\n", offset);
  if (lineFeed === -1) return content.includes("\r") ? "\r" : "\n";
  return content[lineFeed - 1] === "\r" ? "\r\n" : "\n";
}

/**
 * Applies LF-space replacements directly into `originalContent` so every
 * untouched region retains its exact original bytes and CRLF/LF line endings,
 * and newlines in `newText` inherit the line ending at the replaced region.
 */
export function applyReplacementsToOriginal(
  originalContent: string,
  replacements: readonly TextReplacement[],
): string {
  if (replacements.length === 0) return originalContent;
  let crlfBefore = 0;
  let nextCrlf = originalContent.indexOf("\r\n");
  const toOriginal = (offset: number): number => {
    while (nextCrlf !== -1 && nextCrlf - crlfBefore < offset) {
      crlfBefore++;
      nextCrlf = originalContent.indexOf("\r\n", nextCrlf + 2);
    }
    return offset + crlfBefore;
  };
  const parts: string[] = [];
  let endsWithCr = false;
  const push = (part: string) => {
    if (part.length === 0) return;
    if (endsWithCr && part[0] === "\n") parts.push("\n");
    parts.push(part);
    endsWithCr = part[part.length - 1] === "\r";
  };
  let position = 0;
  for (const replacement of replacements) {
    const start = toOriginal(replacement.matchIndex);
    push(originalContent.slice(position, start));
    const ending = getLineEndingAt(originalContent, start);
    push(ending === "\n" ? replacement.newText : replacement.newText.replace(/\n/g, ending));
    position = toOriginal(replacement.matchIndex + replacement.matchLength);
  }
  push(originalContent.slice(position));
  return parts.join("");
}

function getLineSpans(content: string): Array<{ start: number; end: number }> {
  const spans: Array<{ start: number; end: number }> = [];
  let start = 0;
  for (let nl = content.indexOf("\n", start); nl !== -1; nl = content.indexOf("\n", start)) {
    spans.push({ start, end: nl + 1 });
    start = nl + 1;
  }
  spans.push({ start, end: content.length });
  return spans;
}

function applyReplacementsInSpace(
  content: string,
  replacements: readonly TextReplacement[],
  baseOffset = 0,
): string {
  if (replacements.length === 0) return content;
  let ordered = replacements;
  for (let i = 1; i < replacements.length; i++) {
    if (replacements[i]!.matchIndex < replacements[i - 1]!.matchIndex) {
      ordered = [...replacements].sort((a, b) => a.matchIndex - b.matchIndex);
      break;
    }
  }
  const parts: string[] = [];
  let position = 0;
  for (const replacement of ordered) {
    const start = replacement.matchIndex - baseOffset;
    if (start < position) {
      throw new Error("Overlapping edit replacements are not supported.");
    }
    if (start > position) {
      parts.push(content.slice(position, start));
    }
    if (replacement.newText.length > 0) {
      parts.push(replacement.newText);
    }
    position = start + replacement.matchLength;
  }
  if (position < content.length) {
    parts.push(content.slice(position));
  }
  return parts.join("");
}

/**
 * Maps fuzzy-space replacements back onto LF original lines so untouched lines
 * keep their exact original whitespace/punctuation bytes.
 */
function widenReplacementsToLines(
  originalLF: string,
  fuzzyLF: string,
  replacements: readonly TextReplacement[],
  displayPath: string,
): TextReplacement[] {
  const originalLines = getLineSpans(originalLF);
  const fuzzyLines = getLineSpans(fuzzyLF);
  if (originalLines.length !== fuzzyLines.length) {
    throw new Error(
      `Unable to map fuzzy match safely onto original lines in ${displayPath}; pass exact text from read_file.`,
    );
  }
  const groups: Array<{ startLine: number; endLine: number; items: TextReplacement[] }> = [];
  let sorted = replacements;
  for (let i = 1; i < replacements.length; i++) {
    if (replacements[i]!.matchIndex < replacements[i - 1]!.matchIndex) {
      sorted = [...replacements].sort((a, b) => a.matchIndex - b.matchIndex);
      break;
    }
  }
  let lineCursor = 0;
  for (const replacement of sorted) {
    const startOffset = replacement.matchIndex;
    const endOffset = replacement.matchIndex + replacement.matchLength;
    while (lineCursor < fuzzyLines.length && fuzzyLines[lineCursor]!.end <= startOffset) {
      lineCursor++;
    }
    const startSpan = fuzzyLines[lineCursor];
    const startLine =
      startSpan && startOffset >= startSpan.start && startOffset < startSpan.end ? lineCursor : -1;
    if (startLine === -1) {
      throw new Error(
        `Unable to map fuzzy match safely onto original lines in ${displayPath}; pass exact text from read_file.`,
      );
    }
    let endLine = startLine;
    while (endLine < fuzzyLines.length && fuzzyLines[endLine]!.end < endOffset) {
      endLine++;
    }
    if (endLine >= fuzzyLines.length) {
      throw new Error(
        `Unable to map fuzzy match safely onto original lines in ${displayPath}; pass exact text from read_file.`,
      );
    }
    const current = groups[groups.length - 1];
    if (current && startLine < current.endLine) {
      current.endLine = Math.max(current.endLine, endLine + 1);
      current.items.push(replacement);
    } else {
      groups.push({ startLine, endLine: endLine + 1, items: [replacement] });
    }
  }
  return groups.map((group) => {
    const fuzzyStart = fuzzyLines[group.startLine]!.start;
    const fuzzyEnd = fuzzyLines[group.endLine - 1]!.end;
    const originalStart = originalLines[group.startLine]!.start;
    const originalEnd = originalLines[group.endLine - 1]!.end;
    return {
      matchIndex: originalStart,
      matchLength: originalEnd - originalStart,
      newText: applyReplacementsInSpace(
        fuzzyLF.slice(fuzzyStart, fuzzyEnd),
        group.items,
        fuzzyStart,
      ),
    };
  });
}

function findAllOccurrences(haystack: string, needle: string): number[] {
  const indices: number[] = [];
  for (
    let at = haystack.indexOf(needle);
    at !== -1;
    at = haystack.indexOf(needle, at + needle.length)
  ) {
    indices.push(at);
  }
  return indices;
}

function extractHunk(raw: unknown, defaultReplaceAll?: boolean): EditHunk | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return undefined;
  const obj = raw as Record<string, unknown>;
  const oldStr =
    typeof obj.old_string === "string"
      ? obj.old_string
      : typeof obj.oldText === "string"
        ? obj.oldText
        : undefined;
  const newStr =
    typeof obj.new_string === "string"
      ? obj.new_string
      : typeof obj.newText === "string"
        ? obj.newText
        : undefined;
  if (oldStr === undefined || newStr === undefined) return undefined;
  const replaceAll = typeof obj.replace_all === "boolean" ? obj.replace_all : defaultReplaceAll;
  return {
    old_string: oldStr,
    new_string: newStr,
    ...(replaceAll !== undefined ? { replace_all: replaceAll } : {}),
  };
}

/**
 * Normalizes single-edit `{ old_string, new_string }`, batched `edits[]`, and
 * defensively stringified `edits` JSON into an ordered list of EditHunks.
 */
export function normalizeEditHunks(params: unknown): EditHunk[] {
  if (!params || typeof params !== "object" || Array.isArray(params)) {
    throw new Error("edit_file requires old_string/new_string or a non-empty edits array.");
  }
  const record = params as Record<string, unknown>;
  const topReplaceAll = typeof record.replace_all === "boolean" ? record.replace_all : undefined;
  const hunks: EditHunk[] = [];

  if (
    record.old_string !== undefined ||
    record.new_string !== undefined ||
    record.oldText !== undefined ||
    record.newText !== undefined
  ) {
    const single = extractHunk(record, topReplaceAll);
    if (!single) {
      throw new Error("old_string and new_string must both be strings.");
    }
    hunks.push(single);
  }

  let rawEdits: unknown = record.edits;
  if (typeof rawEdits === "string") {
    try {
      rawEdits = JSON.parse(rawEdits);
    } catch {
      throw new Error("edits must be an array of { old_string, new_string } objects.");
    }
  }
  if (rawEdits !== undefined) {
    const list = Array.isArray(rawEdits) ? rawEdits : [rawEdits];
    for (let i = 0; i < list.length; i++) {
      const hunk = extractHunk(list[i], topReplaceAll);
      if (!hunk) {
        throw new Error(`edits[${i}] must have string old_string and new_string.`);
      }
      hunks.push(hunk);
    }
  }

  if (hunks.length === 0) {
    throw new Error("edit_file requires old_string/new_string or a non-empty edits array.");
  }
  for (let i = 0; i < hunks.length; i++) {
    if (hunks[i]!.old_string.length === 0) {
      throw new Error(
        hunks.length === 1
          ? "old_string must not be empty."
          : `edits[${i}].old_string must not be empty.`,
      );
    }
  }
  return hunks;
}

/**
 * Applies ordered hunks atomically against `original` (preserving BOM and
 * CRLF/LF line endings of untouched regions). Throws on any missing or
 * non-unique match without mutating anything on disk.
 */
export function applyEditHunks(
  original: string,
  hunks: readonly EditHunk[],
  displayPath: string,
): { updated: string; appliedCount: number } {
  const hasBom = original.startsWith("\uFEFF");
  let working = hasBom ? original.slice(1) : original;
  let totalReplacements = 0;

  for (let i = 0; i < hunks.length; i++) {
    const hunk = hunks[i]!;
    const label = hunks.length === 1 ? "old_string" : `edits[${i}].old_string`;
    const lfContent = normalizeToLF(working);
    const lfOld = normalizeToLF(hunk.old_string);
    const lfNew = normalizeToLF(hunk.new_string);

    let exactMatches = findAllOccurrences(lfContent, lfOld);
    let replacements: TextReplacement[];

    if (exactMatches.length > 0) {
      if (!hunk.replace_all && exactMatches.length > 1) {
        throw new Error(
          `${label} is not unique in ${displayPath} (${exactMatches.length} matches). Add more context or set replace_all.`,
        );
      }
      replacements = exactMatches.map((index) => ({
        matchIndex: index,
        matchLength: lfOld.length,
        newText: lfNew,
      }));
    } else {
      const fuzzyContent = normalizeForFuzzyMatch(lfContent);
      const fuzzyOld = normalizeForFuzzyMatch(lfOld);
      const fuzzyMatches = fuzzyOld.length > 0 ? findAllOccurrences(fuzzyContent, fuzzyOld) : [];
      if (fuzzyMatches.length === 0) {
        const numbered = hunk.old_string.split("\n").every((line) => /^(?:\d+\t|$)/u.test(line));
        throw new Error(
          `${label} not found in ${displayPath}.${numbered ? " Leave out the line numbers read_file adds." : ""}`,
        );
      }
      if (!hunk.replace_all && fuzzyMatches.length > 1) {
        throw new Error(
          `${label} is not unique in ${displayPath} (${fuzzyMatches.length} matches). Add more context or set replace_all.`,
        );
      }
      const fuzzyReplacements = fuzzyMatches.map((index) => ({
        matchIndex: index,
        matchLength: fuzzyOld.length,
        newText: lfNew,
      }));
      replacements = widenReplacementsToLines(
        lfContent,
        fuzzyContent,
        fuzzyReplacements,
        displayPath,
      );
      exactMatches = fuzzyMatches;
    }

    working =
      working === lfContent
        ? applyReplacementsInSpace(working, replacements)
        : applyReplacementsToOriginal(working, replacements);
    totalReplacements += exactMatches.length;
  }

  return {
    updated: hasBom ? `\uFEFF${working}` : working,
    appliedCount: totalReplacements,
  };
}

/**
 * Generates a compact bounded diff preview (~20 lines max) comparing `before`
 * and `after` (LF-normalized for display). Returns empty string if identical.
 */
export function compactEditDiffSnippet(before: string, after: string, maxLines = 20): string {
  const oldLines = normalizeToLF(before).split("\n");
  const newLines = normalizeToLF(after).split("\n");
  if (oldLines.length > 0 && oldLines[oldLines.length - 1] === "") oldLines.pop();
  if (newLines.length > 0 && newLines[newLines.length - 1] === "") newLines.pop();

  let prefix = 0;
  while (
    prefix < oldLines.length &&
    prefix < newLines.length &&
    oldLines[prefix] === newLines[prefix]
  ) {
    prefix++;
  }
  let oldEnd = oldLines.length;
  let newEnd = newLines.length;
  while (oldEnd > prefix && newEnd > prefix && oldLines[oldEnd - 1] === newLines[newEnd - 1]) {
    oldEnd--;
    newEnd--;
  }
  if (prefix === oldEnd && prefix === newEnd) return "";

  const out: string[] = [];
  const ctxBeforeStart = Math.max(0, prefix - 1);
  out.push(
    `@@ -${ctxBeforeStart + 1},${Math.max(1, oldEnd - ctxBeforeStart)} +${ctxBeforeStart + 1},${Math.max(1, newEnd - ctxBeforeStart)} @@`,
  );
  for (let i = ctxBeforeStart; i < prefix; i++) {
    out.push(` ${oldLines[i]!.slice(0, 160)}`);
  }
  for (let i = prefix; i < oldEnd && out.length < maxLines; i++) {
    out.push(`-${oldLines[i]!.slice(0, 160)}`);
  }
  for (let i = prefix; i < newEnd && out.length < maxLines; i++) {
    out.push(`+${newLines[i]!.slice(0, 160)}`);
  }
  if (oldEnd < oldLines.length && out.length < maxLines) {
    out.push(` ${oldLines[oldEnd]!.slice(0, 160)}`);
  }
  const totalChanged = oldEnd - prefix + (newEnd - prefix);
  const shownChanged = out.filter((line) => line.startsWith("-") || line.startsWith("+")).length;
  if (shownChanged < totalChanged) {
    out.push(`… (${totalChanged - shownChanged} more changed lines)`);
  }
  return out.join("\n");
}
