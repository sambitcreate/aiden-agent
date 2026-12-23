import assert from "node:assert/strict";
import test from "node:test";
import { GenerationTimelineProjector } from "./generation-timeline.js";
import { clearStreamedToolOutput, forwardToolExecutionUpdate } from "./tool-output-ipc.js";
import {
  extractToolOutputChunks,
  MAX_TOOL_OUTPUT_DELTA_CHARS,
  parseToolOutputNotification,
  type ToolOutputNotification,
} from "../../renderer/shared/tool-output.js";
import type { GenerationTimeline } from "../../renderer/shared/generation-timeline.js";

test("tool_execution_update emits chat:tool-output without republishing chat:timeline or mutating AgentToolStep", () => {
  const timelineSnapshots: GenerationTimeline[] = [];
  const timeline = new GenerationTimelineProjector("stream-1", (snapshot) => {
    timelineSnapshots.push(snapshot);
  });
  timeline.toolStarted("provider-call-1", "run_command", {
    command: "npm test",
    description: "Runs the unit tests",
  });
  timeline.toolRunning("provider-call-1");
  const snapshotsBeforeUpdate = timelineSnapshots.length;
  const initialStep = structuredClone(timeline.snapshot().steps[0]);

  const sent: Array<{ streamId: string; payload: ToolOutputNotification }> = [];
  const streamed = new Set<string>();

  const emitted = forwardToolExecutionUpdate({
    streamId: "stream-1",
    event: {
      toolCallId: "provider-call-1",
      partialResult: {
        content: [{ type: "text", text: "PASS test.ts\n" }],
        details: {
          kind: "shell_output_delta",
          chunks: [
            { stream: "stdout", text: "PASS test.ts\n" },
            { stream: "stderr", text: "warn: slow test\n" },
          ],
        },
      },
    },
    timeline,
    streamedToolOutputCalls: streamed,
    sendToolOutput: (streamId, payload) => sent.push({ streamId, payload }),
  });

  assert.equal(emitted, true);
  // Timeline was NOT republished on repeated running ticks.
  assert.equal(timelineSnapshots.length, snapshotsBeforeUpdate);
  // AgentToolStep was NOT mutated and carries zero raw shell output.
  assert.deepEqual(timeline.snapshot().steps[0], initialStep);
  assert.equal(JSON.stringify(timeline.snapshot()).includes("PASS test.ts"), false);
  assert.equal(JSON.stringify(timeline.snapshot()).includes("npm test"), false);

  // Ephemeral chat:tool-output was emitted with the renderer-safe publicToolCallId.
  const publicId = timeline.publicToolCallId("provider-call-1");
  assert.ok(publicId);
  assert.deepEqual(sent, [
    {
      streamId: "stream-1",
      payload: {
        streamId: "stream-1",
        toolCallId: publicId,
        chunks: [
          { stream: "stdout", text: "PASS test.ts\n" },
          { stream: "stderr", text: "warn: slow test\n" },
        ],
      },
    },
  ]);

  // Clearing on tool_execution_end sends a single clear notification.
  assert.equal(
    clearStreamedToolOutput({
      streamId: "stream-1",
      toolCallId: "provider-call-1",
      timeline,
      streamedToolOutputCalls: streamed,
      sendToolOutput: (streamId, payload) => sent.push({ streamId, payload }),
    }),
    true,
  );
  assert.deepEqual(sent[1], {
    streamId: "stream-1",
    payload: {
      streamId: "stream-1",
      toolCallId: publicId,
      clear: true,
    },
  });
  // A second clear for the same call is a no-op.
  assert.equal(
    clearStreamedToolOutput({
      streamId: "stream-1",
      toolCallId: "provider-call-1",
      timeline,
      streamedToolOutputCalls: streamed,
      sendToolOutput: (streamId, payload) => sent.push({ streamId, payload }),
    }),
    false,
  );
});

test("extractToolOutputChunks and parseToolOutputNotification bound deltas and reject invalid payloads", () => {
  const huge = "a".repeat(MAX_TOOL_OUTPUT_DELTA_CHARS + 500) + "TAIL";
  const chunks = extractToolOutputChunks({
    content: [{ type: "text", text: huge }],
    details: { kind: "shell_output_delta", chunks: [{ stream: "stdout", text: huge }] },
  });
  assert.equal(chunks.length, 1);
  assert.equal(chunks[0]!.text.length, MAX_TOOL_OUTPUT_DELTA_CHARS);
  assert.equal(chunks[0]!.text.endsWith("TAIL"), true);

  assert.equal(parseToolOutputNotification(null), null);
  assert.equal(
    parseToolOutputNotification({ streamId: "../bad", toolCallId: "t1", clear: true }),
    null,
  );
  assert.equal(
    parseToolOutputNotification({
      streamId: "stream-1",
      toolCallId: "tool-1",
      chunks: [{ stream: "stdin", text: "nope" }],
    }),
    null,
  );
  assert.deepEqual(
    parseToolOutputNotification({
      streamId: "stream-1",
      toolCallId: "tool-1",
      chunks: [
        { stream: "stdout", text: "hello " },
        { stream: "stdout", text: "world\n" },
      ],
    }),
    {
      streamId: "stream-1",
      toolCallId: "tool-1",
      chunks: [{ stream: "stdout", text: "hello world\n" }],
    },
  );
});
