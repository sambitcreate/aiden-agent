/**
 * Streaming credential redaction for live `run_command` stdout/stderr chunks.
 *
 * Built directly on the repo's shared redaction table (`./redaction.js`) so
 * raw command output (`env`, `cat .env`, bearer/basic headers, bare vendor
 * tokens, URL credentials, and multiline PEM/PuTTY private keys) is redacted
 * BEFORE truncation or IPC emission — including when a secret or PEM block
 * spans multiple streaming chunks or arrives unclosed.
 */

import { redactCredentialTokens, redactUrlCredentials } from "./redaction.js";

const REDACTED = "[REDACTED]";
const URL_REDACTED = "***";
const REDACTED_PRIVATE_KEY = "[REDACTED PRIVATE KEY]";

const MAX_OPEN_LINE_CHARS = 4096;
const OPEN_LINE_CARRY_CHARS = 1024;
const MIN_OPEN_LINE_CARRY_CHARS = 512;
const ACTIVE_SECRET_CARRY_EDGE_CHARS = 256;
const MAX_ACTIVE_SECRET_BACKTRACK_CANDIDATES = 16;
const MAX_PEM_END_CARRY_CHARS = 128;

/**
 * Matches keyed env / dotenv / JSON / YAML / HTTP-header secret assignments
 * such as `OPENAI_API_KEY=...`, `AWS_SECRET_ACCESS_KEY=...`, `DB_PASSWORD=...`,
 * `DATABASE_URL=...`, `Authorization: Bearer ...`, or `"client_secret": "..."`.
 *
 * Anchored with `(?<![A-Za-z0-9_-])` and bounded namespace prefix `{0,48}` to
 * remain strictly linear-time (ReDoS-safe) on arbitrary command output.
 */
const ENV_OR_KEYED_SECRET_ASSIGNMENT =
  /((?<![A-Za-z0-9_?&-])(?:[A-Za-z0-9_-]{0,48}[_-])?(?:access[._ -]?token|api[._ -]?key|auth(?:orization)?[._ -]?token|authorization|aws[._ -]?(?:access[._ -]?key[._ -]?id|secret[._ -]?access[._ -]?key|session[._ -]?token)|client[._ -]?secret|connection[._ -]?string|cookie|credential(?:s)?|database[._ -]?url|db[._ -]?url|encryption[._ -]?key|github[._ -]?token|id[._ -]?token|passwd|password|private[._ -]?key|private[._ -]?token|pwd|refresh[._ -]?token|secret(?:[._ -]?(?:key|token))?|session[._ -]?(?:id|key|secret|token)|set[._ -]?cookie|signing[._ -]?key|token)["']?[ \t]*[:=][ \t]*)(?:(?:Basic|Bearer)[ \t]+[^\s,;&\r\n]+|"(?:\\.|[^"\\\r\n])*"|'(?:\\.|[^'\\\r\n])*'|[^\s,;&\r\n]+)/giu;

const STANDALONE_AUTH_SCHEME = /(?<![A-Za-z0-9])(Bearer|Basic)[ \t]+[A-Za-z0-9._~+/=-]{8,}/giu;

const PEM_BEGIN_MARKER = /-----BEGIN (?:[^-\r\n]+ )?PRIVATE KEY(?: BLOCK)?-----/iu;

const PEM_END_MARKER = /-----END (?:[^-\r\n]+ )?PRIVATE KEY(?: BLOCK)?-----/iu;

const PUTTY_PRIVATE_KEY_HEADER = /PuTTY-User-Key-File-[123]:/iu;

/**
 * Redact single-line secrets (URL credentials, env/config secret assignments,
 * Bearer/Basic tokens, and bare vendor credential tokens). Idempotent.
 */
export function redactCommandOutputLine(line: string): string {
  if (!line) return line;
  let result = redactUrlCredentials(line);
  result = result.replace(ENV_OR_KEYED_SECRET_ASSIGNMENT, `$1${REDACTED}`);
  result = result.replace(STANDALONE_AUTH_SCHEME, `$1 ${REDACTED}`);
  result = redactCredentialTokens(result, REDACTED);
  return result;
}

export type CommandOutputRedactionStep =
  | { kind: "noop" }
  | { kind: "append"; text: string }
  | { kind: "rewrite_suffix"; removeChars: number; text: string };

/**
 * Stateful streaming redactor for one command output stream.
 *
 * Tracks multiline private-key blocks (`inPrivateKeyBlock` / `inPuttyKeyBlock`)
 * and the current incomplete line (`openLineRaw`) so secrets or PEM headers
 * split across arbitrary stdout/stderr chunks are redacted before buffering or
 * truncation.
 */
export class CommandOutputRedactor {
  private inPrivateKeyBlock = false;
  private inPuttyKeyBlock = false;
  private puttyHeaderLineComplete = false;
  private openLineRaw = "";
  private openLineEmitted = "";

  push(chunk: string): CommandOutputRedactionStep {
    if (!chunk) return { kind: "noop" };

    // If the previous incomplete line ended with `\r` outside a key block and
    // the next chunk does not start with `\n`, that `\r` was a standalone
    // carriage return (e.g. progress bar update), so flush the completed line.
    if (
      !this.inPrivateKeyBlock &&
      !this.inPuttyKeyBlock &&
      this.openLineRaw.endsWith("\r") &&
      chunk.charCodeAt(0) !== 10 /* \n */
    ) {
      this.openLineRaw = "";
      this.openLineEmitted = "";
    }

    let removeChars: number | null = null;
    let out = "";
    let cursor = 0;

    while (cursor < chunk.length) {
      const lineEnd = this.findNextLineEnd(chunk, cursor);
      if (lineEnd !== -1) {
        const segment = chunk.slice(cursor, lineEnd + 1);
        cursor = lineEnd + 1;
        const rawLine = this.openLineRaw + segment;
        const prevEmitted = this.openLineEmitted;
        this.openLineRaw = "";
        this.openLineEmitted = "";

        const redactedLine = this.processLine(rawLine, true);
        if (prevEmitted.length === 0) {
          out += redactedLine;
        } else if (redactedLine.startsWith(prevEmitted)) {
          out += redactedLine.slice(prevEmitted.length);
        } else {
          // Only the first line in a push can have a prior emitted partial line.
          removeChars = prevEmitted.length;
          out = redactedLine;
        }
      } else {
        const segment = chunk.slice(cursor);
        cursor = chunk.length;
        const prevEmitted = this.openLineEmitted;
        const rawLine = this.openLineRaw + segment;

        if (this.inPrivateKeyBlock || this.inPuttyKeyBlock) {
          const redactedPartial = this.processInsideKeyBlock(rawLine, false);
          if (this.inPrivateKeyBlock || this.inPuttyKeyBlock) {
            // Still inside key block: retain only enough tail to recognize an END marker.
            this.openLineRaw =
              rawLine.length > MAX_PEM_END_CARRY_CHARS
                ? rawLine.slice(rawLine.length - MAX_PEM_END_CARRY_CHARS)
                : rawLine;
            this.openLineEmitted = "";
          } else {
            // Key block ended mid-line; keep the remainder after END as the new open line.
            if (redactedPartial.remainderRaw.length > MAX_OPEN_LINE_CHARS) {
              const compacted = this.compactOpenLine(
                redactedPartial.remainderRaw,
                redactedPartial.emitted,
              );
              this.openLineRaw = compacted.raw;
              this.openLineEmitted = compacted.emitted;
            } else {
              this.openLineRaw = redactedPartial.remainderRaw;
              this.openLineEmitted = redactedPartial.emitted;
            }
            out += redactedPartial.emitted;
          }
        } else {
          const redactedPartial = this.processOutsideKeyBlock(rawLine, false);
          if (this.inPrivateKeyBlock || this.inPuttyKeyBlock) {
            // Entered a private-key block on this partial line; emit the placeholder now
            // and suppress any key body that follows.
            this.openLineRaw = "";
            this.openLineEmitted = "";
            if (prevEmitted.length === 0) {
              out += redactedPartial;
            } else if (redactedPartial.startsWith(prevEmitted)) {
              out += redactedPartial.slice(prevEmitted.length);
            } else {
              removeChars = prevEmitted.length;
              out = redactedPartial;
            }
          } else {
            // Keep openLineRaw bounded with a sliding carry window on huge single-line streams.
            if (rawLine.length > MAX_OPEN_LINE_CHARS) {
              const compacted = this.compactOpenLine(rawLine, redactedPartial);
              this.openLineRaw = compacted.raw;
              this.openLineEmitted = compacted.emitted;
            } else {
              this.openLineRaw = rawLine;
              this.openLineEmitted = redactedPartial;
            }
            if (prevEmitted.length === 0) {
              out += redactedPartial;
            } else if (redactedPartial.startsWith(prevEmitted)) {
              out += redactedPartial.slice(prevEmitted.length);
            } else {
              removeChars = prevEmitted.length;
              out = redactedPartial;
            }
          }
        }
      }
    }

    if (removeChars !== null) {
      return { kind: "rewrite_suffix", removeChars, text: out };
    }
    if (out.length === 0) return { kind: "noop" };
    return { kind: "append", text: out };
  }

  /** Redact a complete text buffer in one shot (utility for tests and non-streaming callers). */
  static redactText(text: string): string {
    const redactor = new CommandOutputRedactor();
    const step = redactor.push(text);
    return step.kind === "noop" ? "" : step.text;
  }

  private findNextLineEnd(chunk: string, cursor: number): number {
    const nl = chunk.indexOf("\n", cursor);
    if (this.inPrivateKeyBlock || this.inPuttyKeyBlock) {
      return nl;
    }
    const cr = chunk.indexOf("\r", cursor);
    if (cr === -1 || (nl !== -1 && nl < cr)) {
      return nl;
    }
    // `cr` appears before `nl` (or there is no `nl`). Keep `\r\n` together as one line;
    // split standalone `\r` immediately unless it is the last character of `chunk`, in
    // which case wait for the next chunk to distinguish `\r` from split `\r\n`.
    if (cr + 1 < chunk.length) {
      return chunk.charCodeAt(cr + 1) === 10 /* \n */ ? cr + 1 : cr;
    }
    return -1;
  }

  private compactOpenLine(
    rawLine: string,
    redactedPartial: string,
  ): { raw: string; emitted: string } {
    const targetStart = Math.max(0, rawLine.length - OPEN_LINE_CARRY_CHARS);
    const searchEnd = Math.max(targetStart, rawLine.length - MIN_OPEN_LINE_CARRY_CHARS);
    const candidateStarts: number[] = [];
    const pushCandidate = (index: number) => {
      if (index >= 0 && index < rawLine.length && !candidateStarts.includes(index)) {
        candidateStarts.push(index);
      }
    };
    const isWhitespace = (code: number) => code === 32 /* ' ' */ || code === 9 /* '\t' */;
    const isSecondaryDelimiter = (code: number) =>
      code === 44 /* ',' */ ||
      code === 59 /* ';' */ ||
      code === 123 /* '{' */ ||
      code === 125 /* '}' */ ||
      code === 91 /* '[' */ ||
      code === 93 /* ']' */;

    // Prefer whitespace boundaries within the leading half of the carry window so we
    // keep at least MIN_OPEN_LINE_CARRY_CHARS without slicing inside a token or header.
    // Try both the earliest and latest boundary in the window so a secret straddling
    // `targetStart` does not force an empty reset when a later boundary is clean.
    let firstWs = -1;
    let lastWs = -1;
    let firstDelim = -1;
    let lastDelim = -1;
    for (let i = targetStart; i < searchEnd; i += 1) {
      const code = rawLine.charCodeAt(i);
      if (isWhitespace(code)) {
        if (firstWs === -1) firstWs = i + 1;
        lastWs = i + 1;
      } else if (isSecondaryDelimiter(code)) {
        if (firstDelim === -1) firstDelim = i + 1;
        lastDelim = i + 1;
      }
    }
    if (firstWs !== -1) pushCandidate(firstWs);
    if (lastWs !== -1) pushCandidate(lastWs);
    if (firstDelim !== -1) pushCandidate(firstDelim);
    if (lastDelim !== -1) pushCandidate(lastDelim);

    // Fallback: exact carry window start (avoid splitting a UTF-16 surrogate pair).
    let fallbackStart = targetStart;
    if (
      fallbackStart > 0 &&
      fallbackStart < rawLine.length &&
      rawLine.charCodeAt(fallbackStart) >= 0xdc00 &&
      rawLine.charCodeAt(fallbackStart) <= 0xdfff
    ) {
      fallbackStart += 1;
    }
    pushCandidate(fallbackStart);

    for (const start of candidateStarts) {
      const carryRaw = rawLine.slice(start);
      const carryRedacted = redactCommandOutputLine(carryRaw);
      if (redactedPartial.endsWith(carryRedacted)) {
        return { raw: carryRaw, emitted: carryRedacted };
      }
    }

    // If the line currently ends inside an active redacted secret that started before
    // `targetStart` (e.g. a long JWT, cookie, or env value), retain a bounded compressed
    // prefix+suffix of that active secret so continuations in subsequent chunks stay redacted.
    if (redactedPartial.endsWith(REDACTED) || redactedPartial.endsWith(URL_REDACTED)) {
      const backtrackStarts: number[] = [];
      const pushBacktrack = (index: number) => {
        if (index >= 0 && index < targetStart && !backtrackStarts.includes(index)) {
          backtrackStarts.push(index);
        }
      };
      for (
        let i = targetStart - 1;
        i >= 0 && backtrackStarts.length < MAX_ACTIVE_SECRET_BACKTRACK_CANDIDATES;
        i -= 1
      ) {
        const code = rawLine.charCodeAt(i);
        if (isWhitespace(code) || isSecondaryDelimiter(code)) {
          pushBacktrack(i + 1);
        } else if (code === 63 /* '?' */ || code === 38 /* '&' */) {
          // URL_SECRET_QUERY requires the leading `?` or `&`.
          pushBacktrack(i);
        }
      }
      pushBacktrack(0);

      for (const start of backtrackStarts) {
        let carryRaw: string;
        if (rawLine.length - start <= OPEN_LINE_CARRY_CHARS) {
          carryRaw = rawLine.slice(start);
        } else {
          let headEnd = Math.min(rawLine.length, start + ACTIVE_SECRET_CARRY_EDGE_CHARS);
          if (
            headEnd > start &&
            headEnd < rawLine.length &&
            rawLine.charCodeAt(headEnd) >= 0xdc00 &&
            rawLine.charCodeAt(headEnd) <= 0xdfff
          ) {
            headEnd -= 1;
          }
          let tailStart = Math.max(headEnd, rawLine.length - ACTIVE_SECRET_CARRY_EDGE_CHARS);
          if (
            tailStart > headEnd &&
            tailStart < rawLine.length &&
            rawLine.charCodeAt(tailStart) >= 0xdc00 &&
            rawLine.charCodeAt(tailStart) <= 0xdfff
          ) {
            tailStart += 1;
          }
          carryRaw = rawLine.slice(start, headEnd) + rawLine.slice(tailStart);
        }
        const carryRedacted = redactCommandOutputLine(carryRaw);
        if (carryRedacted.length > 0 && redactedPartial.endsWith(carryRedacted)) {
          return { raw: carryRaw, emitted: carryRedacted };
        }
      }
    }

    return { raw: "", emitted: "" };
  }

  private processLine(line: string, isCompleteLine: boolean): string {
    if (this.inPrivateKeyBlock || this.inPuttyKeyBlock) {
      return this.processInsideKeyBlock(line, isCompleteLine).emitted;
    }
    return this.processOutsideKeyBlock(line, isCompleteLine);
  }

  private processInsideKeyBlock(
    line: string,
    isCompleteLine: boolean,
  ): { emitted: string; remainderRaw: string } {
    if (this.inPrivateKeyBlock) {
      const endMatch = PEM_END_MARKER.exec(line);
      if (!endMatch) {
        return { emitted: "", remainderRaw: "" };
      }
      this.inPrivateKeyBlock = false;
      const after = line.slice(endMatch.index + endMatch[0].length);
      if (!after || after === "\n" || after === "\r\n") {
        return { emitted: "", remainderRaw: "" };
      }
      return {
        emitted: this.processOutsideKeyBlock(after, isCompleteLine),
        remainderRaw: after,
      };
    }

    // PuTTY key blocks terminate on an empty line or at end of stream.
    if (this.inPuttyKeyBlock) {
      if (!this.puttyHeaderLineComplete) {
        if (isCompleteLine) {
          this.puttyHeaderLineComplete = true;
          return { emitted: line.endsWith("\n") ? "\n" : "", remainderRaw: "" };
        }
        return { emitted: "", remainderRaw: "" };
      }
      if (isCompleteLine && (line === "\n" || line === "\r\n")) {
        this.inPuttyKeyBlock = false;
        this.puttyHeaderLineComplete = false;
        return { emitted: line, remainderRaw: "" };
      }
      return { emitted: "", remainderRaw: "" };
    }

    return { emitted: "", remainderRaw: "" };
  }

  private processOutsideKeyBlock(line: string, isCompleteLine: boolean): string {
    const pemBegin = PEM_BEGIN_MARKER.exec(line);
    const puttyBegin = PUTTY_PRIVATE_KEY_HEADER.exec(line);

    if (pemBegin && (!puttyBegin || pemBegin.index <= puttyBegin.index)) {
      const before = redactCommandOutputLine(line.slice(0, pemBegin.index));
      const afterBegin = line.slice(pemBegin.index + pemBegin[0].length);
      const sameLineEnd = PEM_END_MARKER.exec(afterBegin);
      if (sameLineEnd) {
        const afterEnd = afterBegin.slice(sameLineEnd.index + sameLineEnd[0].length);
        return `${before}${REDACTED_PRIVATE_KEY}${this.processOutsideKeyBlock(afterEnd, isCompleteLine)}`;
      }
      this.inPrivateKeyBlock = true;
      const suffix = isCompleteLine && line.endsWith("\n") ? "\n" : "";
      return `${before}${REDACTED_PRIVATE_KEY}${suffix}`;
    }

    if (puttyBegin) {
      const before = redactCommandOutputLine(line.slice(0, puttyBegin.index));
      this.inPuttyKeyBlock = true;
      this.puttyHeaderLineComplete = isCompleteLine;
      const suffix = isCompleteLine && line.endsWith("\n") ? "\n" : "";
      return `${before}${REDACTED_PRIVATE_KEY}${suffix}`;
    }

    return redactCommandOutputLine(line);
  }
}
