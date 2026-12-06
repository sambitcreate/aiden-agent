// Reference story: a live streaming reply with thinking and a multi-step live tool ticker (rust/features/transcript/tests/view_capabilities.rs `live_timeline_renders_tool_steps_edge_progress_and_follows_bottom`).
import * as React from "react";
import { Transcript, prompt } from "./fixtures.jsx";

const streamingText = "I will write the fixture now.";
const timeline = {
  version: 3,
  generationId: "gen-1",
  status: "running",
  startedAt: 1,
  steps: [
    {
      id: "think-1",
      order: 0,
      kind: "thinking",
      startedAt: 1,
      updatedAt: 2,
      finishedAt: 2,
      contentOffset: 0,
      reasoningStartOffset: 0,
      reasoningEndOffset: 17,
    },
    {
      id: "tool-1",
      order: 1,
      kind: "tool",
      toolCallId: "write-proof",
      toolName: "write_file",
      label: "Write file",
      status: "completed",
      startedAt: 2,
      updatedAt: 3,
      finishedAt: 3,
      target: "fixture.txt",
      contentOffset: 29,
    },
    {
      id: "tool-2",
      order: 2,
      kind: "tool",
      toolCallId: "call-1",
      toolName: "read_file",
      label: "Read file",
      status: "completed",
      startedAt: 3,
      updatedAt: 4,
      finishedAt: 4,
      target: "src/file_1.rs",
      contentOffset: 29,
    },
    {
      id: "tool-3",
      order: 3,
      kind: "tool",
      toolCallId: "call-2",
      toolName: "read_file",
      label: "Read file",
      status: "completed",
      startedAt: 4,
      updatedAt: 5,
      finishedAt: 5,
      target: "src/file_2.rs",
      contentOffset: 29,
    },
    {
      id: "tool-4",
      order: 4,
      kind: "tool",
      toolCallId: "call-3",
      toolName: "read_file",
      label: "Read file",
      status: "running",
      startedAt: 5,
      updatedAt: 6,
      target: "src/file_3.rs",
      contentOffset: 29,
    },
  ],
};

export default function Story() {
  return (
    <Transcript
      messages={[prompt("Prepare a progress fixture file.")]}
      streamingReasoning="Plan the fixture."
      streamingText={streamingText}
      timeline={timeline}
    />
  );
}
