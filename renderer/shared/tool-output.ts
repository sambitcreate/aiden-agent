import { isPlainObject } from "../../main/shared/guards.js";
import { isSafeSubagentIdentifier } from "./subagent-runs.js";

/** Maximum UTF-16 code units forwarded in one throttled `chat:tool-output` delta. */
export const MAX_TOOL_OUTPUT_DELTA_CHARS = 16 * 1024;
/** Maximum UTF-16 code units retained in memory per active tool call (32 KiB ring buffer). */
export const MAX_LIVE_TOOL_OUTPUT_CHARS = 32 * 1024;
/** Maximum distinct chunks allowed in a single `chat:tool-output` notification. */
const MAX_TOOL_OUTPUT_CHUNKS = 64;

export type ToolOutputStream = "stdout" | "stderr";

export interface ToolOutputChunk {
  stream: ToolOutputStream;
  text: string;
}

export interface ShellOutputDeltaDetails {
  kind: "shell_output_delta";
  chunks: ToolOutputChunk[];
}

/** Ephemeral `chat:tool-output` IPC payload keyed by `streamId` and `toolCallId`. */
export interface ToolOutputNotification {
  streamId: string;
  toolCallId: string;
  chunks?: ToolOutputChunk[];
  clear?: true;
}

function isToolOutputStream(value: unknown): value is ToolOutputStream {
  return value === "stdout" || value === "stderr";
}

function isSafeToolCallId(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= 256;
}

/** Slice the tail of `text` to at most `maxChars` without splitting a UTF-16 surrogate pair. */
export function sliceTailSafe(text: string, maxChars: number): string {
  if (text.length <= maxChars) return text;
  let start = text.length - maxChars;
  const code = text.charCodeAt(start);
  if (code >= 0xdc00 && code <= 0xdfff && start + 1 < text.length) {
    start += 1;
  }
  return text.slice(start);
}

/**
 * Coalesce adjacent chunks from the same stream and cap total length to `maxChars`
 * (keeping the newest tail when a single burst exceeds the cap).
 */
export function compactToolOutputChunks(
  chunks: readonly ToolOutputChunk[],
  maxChars: number = MAX_TOOL_OUTPUT_DELTA_CHARS,
): ToolOutputChunk[] {
  const merged: ToolOutputChunk[] = [];
  for (const chunk of chunks) {
    if (!chunk.text) continue;
    const prev = merged[merged.length - 1];
    if (prev && prev.stream === chunk.stream) {
      prev.text += chunk.text;
    } else {
      merged.push({ stream: chunk.stream, text: chunk.text });
    }
  }
  let total = 0;
  for (const chunk of merged) total += chunk.text.length;
  if (total <= maxChars) return merged;

  let drop = total - maxChars;
  const trimmed: ToolOutputChunk[] = [];
  for (const chunk of merged) {
    if (drop <= 0) {
      trimmed.push(chunk);
      continue;
    }
    if (chunk.text.length <= drop) {
      drop -= chunk.text.length;
      continue;
    }
    const kept = sliceTailSafe(chunk.text, chunk.text.length - drop);
    drop = 0;
    if (kept) trimmed.push({ stream: chunk.stream, text: kept });
  }
  return trimmed;
}

/** Extract bounded output chunks from a Pi `tool_execution_update` `partialResult`. */
export function extractToolOutputChunks(partialResult: unknown): ToolOutputChunk[] {
  if (!isPlainObject(partialResult)) return [];
  const details = partialResult.details;
  if (
    isPlainObject(details) &&
    details.kind === "shell_output_delta" &&
    Array.isArray(details.chunks)
  ) {
    const extracted: ToolOutputChunk[] = [];
    for (const item of details.chunks) {
      if (!isPlainObject(item)) continue;
      if (!isToolOutputStream(item.stream) || typeof item.text !== "string" || !item.text) {
        continue;
      }
      extracted.push({ stream: item.stream, text: item.text });
      if (extracted.length >= MAX_TOOL_OUTPUT_CHUNKS) break;
    }
    return compactToolOutputChunks(extracted);
  }
  const content = partialResult.content;
  if (Array.isArray(content)) {
    const extracted: ToolOutputChunk[] = [];
    for (const block of content) {
      if (!isPlainObject(block)) continue;
      if (block.type === "text" && typeof block.text === "string" && block.text) {
        extracted.push({ stream: "stdout", text: block.text });
        if (extracted.length >= MAX_TOOL_OUTPUT_CHUNKS) break;
      }
    }
    return compactToolOutputChunks(extracted);
  }
  return [];
}

/** Validate an incoming `chat:tool-output` notification payload in the renderer. */
export function parseToolOutputNotification(payload: unknown): ToolOutputNotification | null {
  if (!isPlainObject(payload)) return null;
  if (!isSafeSubagentIdentifier(payload.streamId) || !isSafeToolCallId(payload.toolCallId)) {
    return null;
  }
  if (payload.clear === true) {
    return {
      streamId: payload.streamId,
      toolCallId: payload.toolCallId,
      clear: true,
    };
  }
  if (!Array.isArray(payload.chunks)) return null;
  const raw: ToolOutputChunk[] = [];
  for (const item of payload.chunks) {
    if (!isPlainObject(item)) return null;
    if (!isToolOutputStream(item.stream) || typeof item.text !== "string") return null;
    if (item.text.length > 0) raw.push({ stream: item.stream, text: item.text });
    if (raw.length >= MAX_TOOL_OUTPUT_CHUNKS) break;
  }
  const chunks = compactToolOutputChunks(raw);
  if (chunks.length === 0) return null;
  return {
    streamId: payload.streamId,
    toolCallId: payload.toolCallId,
    chunks,
  };
}
