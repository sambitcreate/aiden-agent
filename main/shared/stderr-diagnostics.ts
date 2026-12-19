/**
 * Shared bounded stderr diagnostic framer for child processes (stdio MCP
 * servers and ACP harness agents).
 *
 * Strips ANSI escape sequences, groups multiline JSON and Node `util.inspect`
 * object/array blocks into single diagnostic records, enforces a 64 KiB buffer
 * bound with clean overflow recovery, and redacts credentials before emitting
 * any record.
 */

import { redactText } from "./redaction.js";

export const DEFAULT_STDERR_MAX_BUFFER_BYTES = 64 * 1024;

// CSI sequences (`\x1b[...m`, etc.), OSC sequences (`\x1b]...BEL/ST`), and 2-byte ESC sequences.
const ANSI_ESCAPE_SEQUENCE =
  /\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])/gu; // eslint-disable-line no-control-regex -- intentionally matches ESC/BEL control bytes in ANSI escape sequences

/** Strip ANSI terminal escape sequences from `text`. */
export function stripAnsi(text: string): string {
  return text.replace(ANSI_ESCAPE_SEQUENCE, "");
}

export interface StderrDiagnosticFramerOptions {
  /** Called with each ANSI-stripped, redacted, framed diagnostic record. */
  onRecord: (record: string) => void;
  /** Maximum bytes buffered across incomplete lines and open multiline blocks. Default: 64 KiB. */
  maxBufferBytes?: number;
  /** Redaction function applied before every emission. Defaults to the shared redactor. */
  redact?: (text: string) => string;
}

function defaultStderrRedactor(text: string): string {
  return redactText(text, {
    placeholder: "[redacted]",
    preserveAuthScheme: true,
    urlPlaceholder: "[redacted]",
    redactUrls: true,
    includeRegisteredSecrets: true,
  });
}

function utf8Bytes(text: string): number {
  return Buffer.byteLength(text, "utf8");
}

function truncateUtf8(text: string, maxBytes: number): string {
  if (maxBytes <= 0) return "";
  if (utf8Bytes(text) <= maxBytes) return text;
  const buf = Buffer.from(text, "utf8");
  let end = maxBytes;
  // Walk back past UTF-8 continuation bytes (0b10xxxxxx) so we never split a code point.
  while (end > 0 && (buf[end]! & 0xc0) === 0x80) end -= 1;
  return buf.subarray(0, end).toString("utf8");
}

/**
 * Compute the net `{}` / `[]` nesting delta for a single line, ignoring
 * delimiters inside single- or double-quoted strings.
 */
function delimiterDelta(line: string): number {
  let delta = 0;
  let quote: '"' | "'" | undefined;
  let escaped = false;
  for (let index = 0; index < line.length; index += 1) {
    const ch = line[index]!;
    if (escaped) {
      escaped = false;
      continue;
    }
    if (quote) {
      if (ch === "\\") {
        escaped = true;
      } else if (ch === quote) {
        quote = undefined;
      }
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === "{" || ch === "[") {
      delta += 1;
    } else if (ch === "}" || ch === "]") {
      delta -= 1;
    }
  }
  return delta;
}

/**
 * Detect whether a standalone line opens a multiline JSON or Node `util.inspect`
 * block (e.g. `{`, `[`, `Error: failed {`, `Object [Null prototype] {`).
 */
function opensMultilineBlock(line: string): number {
  const trimmed = line.trim();
  if (!trimmed) return 0;
  const endsWithOpener = trimmed.endsWith("{") || trimmed.endsWith("[");
  const startsWithOpener = trimmed.startsWith("{") || trimmed.startsWith("[");
  if (!endsWithOpener && !startsWithOpener) return 0;
  const delta = delimiterDelta(trimmed);
  return delta > 0 ? delta : 0;
}

const PEM_BEGIN_LINE = /^\s*-----BEGIN (?:[^-\n]+ )?PRIVATE KEY-----/iu;
const PEM_END_LINE = /-----END (?:[^-\n]+ )?PRIVATE KEY-----/iu;

export class StderrDiagnosticFramer {
  private readonly onRecord: (record: string) => void;
  private readonly maxBufferBytes: number;
  private readonly redact: (text: string) => string;

  private partial = "";
  private blockLines: string[] = [];
  private blockBytes = 0;
  private blockDepth = 0;
  private pemLines: string[] = [];
  private pemBytes = 0;
  private discardingPem = false;

  constructor(options: StderrDiagnosticFramerOptions) {
    this.onRecord = options.onRecord;
    this.maxBufferBytes = Math.max(256, options.maxBufferBytes ?? DEFAULT_STDERR_MAX_BUFFER_BYTES);
    this.redact = options.redact ?? defaultStderrRedactor;
  }

  /** Feed a raw stderr chunk into the framer. */
  push(chunk: string | Buffer): void {
    try {
      const text = typeof chunk === "string" ? chunk : chunk.toString("utf8");
      if (!text) return;

      this.partial += text;

      let newlineIndex: number;
      while ((newlineIndex = this.partial.indexOf("\n")) >= 0) {
        const rawLine = this.partial.slice(0, newlineIndex).replace(/\r$/u, "");
        this.partial = this.partial.slice(newlineIndex + 1);
        this.handleLine(rawLine);
      }

      this.enforceBufferBound();
    } catch {
      // Framing or redaction failures must never break child-process I/O.
    }
  }

  /** Flush any buffered multiline block and trailing incomplete line. */
  flush(): void {
    try {
      if (this.partial.length > 0) {
        const trailing = this.partial.replace(/\r$/u, "");
        this.partial = "";
        this.handleLine(trailing);
      }
      this.emitPemBlock();
      this.discardingPem = false;
      this.emitBlock();
    } catch {
      // Framing or redaction failures must never break child-process I/O.
    }
  }

  private handleLine(rawLine: string): void {
    const clean = stripAnsi(rawLine);

    if (this.discardingPem) {
      if (PEM_END_LINE.test(clean)) this.discardingPem = false;
      return;
    }

    if (this.pemLines.length > 0) {
      const lineBytes = utf8Bytes(clean) + 1;
      if (this.pemBytes + lineBytes > this.maxBufferBytes) {
        // Overflow inside a PEM block: emit the redacted prefix and drop the
        // remaining key material until the END line.
        this.emitPemBlock();
        this.discardingPem = !PEM_END_LINE.test(clean);
        return;
      }
      this.pemLines.push(clean);
      this.pemBytes += lineBytes;
      if (PEM_END_LINE.test(clean)) this.emitPemBlock();
      return;
    }

    if (this.blockLines.length > 0) {
      const lineBytes = utf8Bytes(clean) + 1;
      if (this.blockBytes + lineBytes > this.maxBufferBytes) {
        // Overflow inside an open multiline block: emit what we have and recover.
        this.emitBlock();
        this.processStandaloneLine(clean);
        return;
      }
      this.blockLines.push(clean);
      this.blockBytes += lineBytes;
      this.blockDepth += delimiterDelta(clean);
      if (this.blockDepth <= 0) {
        this.emitBlock();
      }
      return;
    }

    this.processStandaloneLine(clean);
  }

  private processStandaloneLine(clean: string): void {
    if (!clean.trim()) return;
    if (PEM_BEGIN_LINE.test(clean)) {
      if (PEM_END_LINE.test(clean)) {
        this.emitRecord(clean);
        return;
      }
      const lineBytes = utf8Bytes(clean) + 1;
      if (lineBytes > this.maxBufferBytes) {
        this.emitRecord(clean);
        this.discardingPem = true;
        return;
      }
      this.pemLines = [clean];
      this.pemBytes = lineBytes;
      return;
    }
    const openingDepth = opensMultilineBlock(clean);
    if (openingDepth > 0) {
      const lineBytes = utf8Bytes(clean);
      if (lineBytes >= this.maxBufferBytes) {
        this.emitRecord(clean);
        return;
      }
      this.blockLines = [clean];
      this.blockBytes = lineBytes;
      this.blockDepth = openingDepth;
      return;
    }
    this.emitRecord(clean);
  }

  private enforceBufferBound(): void {
    const partialBytes = utf8Bytes(this.partial);
    if (this.blockBytes + this.pemBytes + partialBytes <= this.maxBufferBytes) return;

    if (this.pemLines.length > 0) {
      this.emitPemBlock();
      this.discardingPem = true;
      this.partial = "";
      return;
    }

    // First flush any open multiline block to reclaim space.
    if (this.blockLines.length > 0) {
      this.emitBlock();
    }

    // If the incomplete line itself still exceeds the bound, emit a bounded slice and reset.
    if (utf8Bytes(this.partial) > this.maxBufferBytes) {
      const clean = stripAnsi(this.partial.replace(/\r$/u, ""));
      this.partial = "";
      if (clean.trim()) {
        this.emitRecord(clean);
      }
    }
  }

  private emitPemBlock(): void {
    if (this.pemLines.length === 0) return;
    const combined = this.pemLines.join("\n");
    this.pemLines = [];
    this.pemBytes = 0;
    this.emitRecord(combined);
  }

  private emitBlock(): void {
    if (this.blockLines.length === 0) return;
    const combined = this.blockLines.join("\n");
    this.blockLines = [];
    this.blockBytes = 0;
    this.blockDepth = 0;
    this.emitRecord(combined);
  }

  private emitRecord(record: string): void {
    if (!record.trim()) return;
    try {
      // Redact the whole record before enforcing the byte bound so truncation
      // can never cut a secret in half and leak its prefix.
      const redacted = this.redact(record);
      const bounded =
        utf8Bytes(redacted) > this.maxBufferBytes
          ? truncateUtf8(redacted, this.maxBufferBytes)
          : redacted;
      this.onRecord(bounded);
    } catch {
      // Redaction or observer failures must never leak raw text or break child I/O.
    }
  }
}

export function createStderrDiagnosticFramer(
  options: StderrDiagnosticFramerOptions,
): StderrDiagnosticFramer {
  return new StderrDiagnosticFramer(options);
}
