// Reference story: a running reply with a finished and a running tool step (golden `tool-activity`).
import * as React from "react";
import { Transcript, prompt } from "./fixtures.jsx";

const timeline = {
  version: 3, generationId: "g", status: "running", startedAt: 1,
  steps: [
    { id: "tool-1", order: 0, kind: "tool", toolCallId: "call-1", toolName: "read_file", label: "Read file",
      status: "completed", startedAt: 1, updatedAt: 2, finishedAt: 2, target: "config.json", contentOffset: 0 },
    { id: "tool-2", order: 1, kind: "tool", toolCallId: "call-2", toolName: "edit_file", label: "Edit file",
      status: "running", startedAt: 2, updatedAt: 2, target: "server.ts", contentOffset: 21 },
  ],
};

export default function Story() {
  return <Transcript messages={[prompt("Check the config and fix the port.")]} streamingText={"Checked the config.\n\n"} timeline={timeline} />;
}
