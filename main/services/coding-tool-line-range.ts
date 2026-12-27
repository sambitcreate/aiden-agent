import { StringDecoder } from "node:string_decoder";

const NEWLINE = 10;

function countLines(bytes: Buffer): number {
  let lines = 0;
  for (let at = bytes.indexOf(NEWLINE); at !== -1; at = bytes.indexOf(NEWLINE, at + 1)) lines++;
  return bytes.length > 0 && bytes[bytes.length - 1] !== NEWLINE ? lines + 1 : lines;
}

/** Decode a byte prefix without leaving half a character at the cut. */
function decodePrefix(bytes: Buffer): string {
  return new StringDecoder("utf8").write(bytes);
}

/** A whole-file read that hit its byte limit: end on a full line and say how to continue. */
export function describeTruncatedRead(bytes: Buffer): string {
  const lastNewline = bytes.lastIndexOf(NEWLINE);
  if (lastNewline === -1) return `${decodePrefix(bytes)}\n… [truncated]`;
  const complete = bytes.subarray(0, lastNewline + 1);
  const lines = countLines(complete);
  return `${complete.toString("utf8")}… [truncated after line ${lines}; continue with offset=${lines + 1}]`;
}

export interface LineRange {
  /** 1-based first line. */
  offset: number;
  /** Most lines to return; the output limit applies either way. */
  limit?: number;
}

/**
 * Lines of a file as `<line>\t<text>`. `bytes` starts at the beginning of the
 * file; `truncated` means the file continues past it.
 */
export function readLineRange(
  bytes: Buffer,
  truncated: boolean,
  range: LineRange,
  maxOutputBytes: number,
): string {
  const lastNewline = truncated ? bytes.lastIndexOf(NEWLINE) : -1;
  // The last line of a truncated buffer is incomplete, so it is not addressable.
  const source = lastNewline === -1 ? bytes : bytes.subarray(0, lastNewline + 1);
  const total = countLines(source);
  if (total === 0) return "[empty file]";
  if (range.offset > total) {
    throw new Error(
      truncated
        ? `offset ${range.offset} is past the part of this file read_file can reach (its first ${total} lines). Use grep or run_command instead.`
        : `offset ${range.offset} is past the end of the file, which has ${total} ${total === 1 ? "line" : "lines"}.`,
    );
  }
  let start = 0;
  for (let line = 1; line < range.offset; line++) start = source.indexOf(NEWLINE, start) + 1;

  const last = Math.min(total, range.limit ? range.offset + range.limit - 1 : total);
  const output: string[] = [];
  let used = 0;
  let line = range.offset;
  let cut = false;
  for (; line <= last; line++) {
    const newline = source.indexOf(NEWLINE, start);
    const end = newline === -1 ? source.length : newline;
    const prefix = `${line}\t`;
    const size = prefix.length + end - start + 1;
    if (used + size > maxOutputBytes) {
      if (output.length > 0) break;
      // One line longer than the whole limit: show what fits, then move past it.
      cut = true;
      output.push(
        prefix + decodePrefix(source.subarray(start, start + maxOutputBytes - prefix.length)),
      );
      line++;
      break;
    }
    output.push(prefix + source.toString("utf8", start, end));
    used += size;
    start = end + 1;
  }
  const shown = line - 1;
  const notes: string[] = [];
  if (cut || (truncated && lastNewline === -1)) notes.push(`line ${shown} is cut short`);
  if (shown < total || (truncated && lastNewline !== -1)) {
    const size = truncated ? `more than ${total}` : `${total}`;
    notes.push(
      `lines ${range.offset}-${shown} of ${size}${shown < total ? `; continue with offset=${shown + 1}` : ""}`,
    );
  }
  return notes.length ? `${output.join("\n")}\n… [${notes.join("; ")}]` : output.join("\n");
}
