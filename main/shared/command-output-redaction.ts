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
const REDACTED_PRIVATE_KEY = "[REDACTED PRIVATE KEY]";

const MAX_OPEN_LINE_CHARS = 64 * 1024;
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
  private openLineRaw = "";
  private openLineEmitted = "";

  push(chunk: string): CommandOutputRedactionStep {
    if (!chunk) return { kind: "noop" };

    let removeChars: number | null = null;
    let out = "";
    let cursor = 0;

    while (cursor < chunk.length) {
      const nl = chunk.indexOf("\n", cursor);
      if (nl !== -1) {
        const segment = chunk.slice(cursor, nl + 1);
        cursor = nl + 1;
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
            this.openLineRaw = redactedPartial.remainderRaw;
            this.openLineEmitted = redactedPartial.emitted;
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
            // Keep openLineRaw bounded on huge single-line streams without newlines.
            if (rawLine.length > MAX_OPEN_LINE_CHARS) {
              this.openLineRaw = "";
              this.openLineEmitted = "";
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
      if (isCompleteLine && (line === "\n" || line === "\r\n")) {
        this.inPuttyKeyBlock = false;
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
      const suffix = isCompleteLine && line.endsWith("\n") ? "\n" : "";
      return `${before}${REDACTED_PRIVATE_KEY}${suffix}`;
    }

    return redactCommandOutputLine(line);
  }
}
