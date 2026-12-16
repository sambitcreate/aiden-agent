import {
  extractToolOutputChunks,
  type ToolOutputNotification,
} from "../../renderer/shared/tool-output.js";
import type { GenerationTimelineProjector } from "./generation-timeline.js";

export interface ToolExecutionUpdateEventLike {
  toolCallId: string;
  partialResult?: unknown;
}

/**
 * Handles a `tool_execution_update` event from Pi: keeps the timeline running
 * (no-op when already running, so `chat:timeline` is not republished) and
 * forwards any live output chunks on the dedicated ephemeral `chat:tool-output`
 * channel keyed by `streamId` and the renderer-safe `publicToolCallId`.
 */
export function forwardToolExecutionUpdate(options: {
  streamId: string;
  event: ToolExecutionUpdateEventLike;
  timeline: Pick<GenerationTimelineProjector, "toolRunning" | "publicToolCallId">;
  streamedToolOutputCalls: Set<string>;
  sendToolOutput: (streamId: string, payload: ToolOutputNotification) => void;
}): boolean {
  const { streamId, event, timeline, streamedToolOutputCalls, sendToolOutput } = options;
  timeline.toolRunning(event.toolCallId);
  const chunks = extractToolOutputChunks(event.partialResult);
  if (chunks.length === 0) return false;
  const publicToolCallId = timeline.publicToolCallId(event.toolCallId);
  if (!publicToolCallId) return false;
  streamedToolOutputCalls.add(publicToolCallId);
  sendToolOutput(streamId, {
    streamId,
    toolCallId: publicToolCallId,
    chunks,
  });
  return true;
}

/**
 * Clears a tool call's ephemeral live output buffer in the renderer once the
 * tool finishes or cancels.
 */
export function clearStreamedToolOutput(options: {
  streamId: string;
  toolCallId: string;
  timeline: Pick<GenerationTimelineProjector, "publicToolCallId">;
  streamedToolOutputCalls: Set<string>;
  sendToolOutput: (streamId: string, payload: ToolOutputNotification) => void;
}): boolean {
  const { streamId, toolCallId, timeline, streamedToolOutputCalls, sendToolOutput } = options;
  const publicToolCallId = timeline.publicToolCallId(toolCallId);
  if (!publicToolCallId || !streamedToolOutputCalls.delete(publicToolCallId)) return false;
  sendToolOutput(streamId, {
    streamId,
    toolCallId: publicToolCallId,
    clear: true,
  });
  return true;
}
