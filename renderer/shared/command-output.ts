export const MAX_COMMAND_TAIL_BYTES = 64 * 1024;

export const COMMAND_TOOL_CALL_ID_PATTERN = /^call-[1-9]\d*$/u;

export function isValidCommandToolCallId(value: unknown): value is string {
  return typeof value === "string" && COMMAND_TOOL_CALL_ID_PATTERN.test(value);
}

export type CommandOutputStatus = "live" | "finished" | "evicted" | "unavailable";

export type CommandOutputFrameKind = "replace" | "append" | "finished" | "evicted";

export interface CommandOutputFrame {
  streamId: string;
  toolCallId: string;
  subscriptionId?: string;
  kind: CommandOutputFrameKind;
  text: string;
  truncated: boolean;
  finished: boolean;
}

export interface CommandOutputSnapshot {
  streamId: string;
  toolCallId: string;
  status: CommandOutputStatus;
  text: string;
  truncated: boolean;
  finished: boolean;
}

export interface CommandOutputViewState {
  text: string;
  truncated: boolean;
  finished: boolean;
  status: CommandOutputStatus;
  loaded: boolean;
}

const VALID_FRAME_KINDS = new Set<CommandOutputFrameKind>([
  "replace",
  "append",
  "finished",
  "evicted",
]);

const utf8Encoder = new TextEncoder();
const utf8Decoder = new TextDecoder("utf-8");

export function utf8ByteLength(text: string): number {
  return utf8Encoder.encode(text).byteLength;
}

/**
 * Trim a UTF-8 string from the front so its encoded byte length is at most
 * `maxBytes`, advancing past continuation bytes so multi-byte code points are
 * never split. Works in both Node main and browser renderer contexts.
 */
export function trimCommandOutputTail(
  text: string,
  maxBytes = MAX_COMMAND_TAIL_BYTES,
): { text: string; bytes: number; trimmed: boolean } {
  const encoded = utf8Encoder.encode(text);
  if (encoded.byteLength <= maxBytes) {
    return { text, bytes: encoded.byteLength, trimmed: false };
  }
  let start = encoded.byteLength - maxBytes;
  // Advance past any UTF-8 continuation bytes (10xxxxxx) to land on a code point boundary.
  while (start < encoded.byteLength && (encoded[start]! & 0xc0) === 0x80) {
    start += 1;
  }
  const sliced = encoded.subarray(start);
  return {
    text: utf8Decoder.decode(sliced),
    bytes: sliced.byteLength,
    trimmed: true,
  };
}

export function initialCommandOutputViewState(): CommandOutputViewState {
  return {
    text: "",
    truncated: false,
    finished: false,
    status: "live",
    loaded: false,
  };
}

export function applyCommandOutputSnapshot(
  prev: CommandOutputViewState,
  snapshot: CommandOutputSnapshot,
  maxBytes = MAX_COMMAND_TAIL_BYTES,
): CommandOutputViewState {
  if (prev.loaded) return prev;
  const bounded = trimCommandOutputTail(snapshot.text, maxBytes);
  return {
    text: bounded.text,
    truncated: snapshot.truncated || bounded.trimmed,
    finished: snapshot.finished,
    status: snapshot.status,
    loaded: true,
  };
}

export function applyCommandOutputFrame(
  prev: CommandOutputViewState,
  frame: CommandOutputFrame,
  maxBytes = MAX_COMMAND_TAIL_BYTES,
): CommandOutputViewState {
  if (frame.kind === "evicted") {
    return {
      text: prev.text,
      truncated: prev.truncated || frame.truncated,
      finished: true,
      status: "evicted",
      loaded: true,
    };
  }
  if (frame.kind === "replace") {
    const bounded = trimCommandOutputTail(frame.text, maxBytes);
    return {
      text: bounded.text,
      truncated: frame.truncated || bounded.trimmed,
      finished: frame.finished,
      status: frame.finished ? "finished" : "live",
      loaded: true,
    };
  }
  const combined = frame.text ? prev.text + frame.text : prev.text;
  const bounded = trimCommandOutputTail(combined, maxBytes);
  const finished = frame.kind === "finished" || prev.finished || frame.finished;
  return {
    text: bounded.text,
    truncated: prev.truncated || frame.truncated || bounded.trimmed,
    finished,
    status: finished ? "finished" : "live",
    loaded: true,
  };
}

export function parseCommandOutputFrame(value: unknown): CommandOutputFrame | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  if (
    typeof record.streamId !== "string" ||
    record.streamId.length === 0 ||
    typeof record.toolCallId !== "string" ||
    record.toolCallId.length === 0 ||
    typeof record.kind !== "string" ||
    !VALID_FRAME_KINDS.has(record.kind as CommandOutputFrameKind) ||
    typeof record.text !== "string" ||
    typeof record.truncated !== "boolean" ||
    typeof record.finished !== "boolean"
  ) {
    return undefined;
  }
  if (
    record.subscriptionId !== undefined &&
    (typeof record.subscriptionId !== "string" || record.subscriptionId.length === 0)
  ) {
    return undefined;
  }
  return {
    streamId: record.streamId,
    toolCallId: record.toolCallId,
    ...(record.subscriptionId !== undefined ? { subscriptionId: record.subscriptionId } : {}),
    kind: record.kind as CommandOutputFrameKind,
    text: record.text,
    truncated: record.truncated,
    finished: record.finished,
  };
}
