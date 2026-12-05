// Reference story: a long Markdown reply with its turn footer (golden `long-markdown`).
import * as React from "react";
import { LONG_MARKDOWN, Transcript, prompt } from "./fixtures.jsx";

const messages = [
  prompt("How do I cut a release?"),
  {
    id: "assistant-1", role: "assistant", content: LONG_MARKDOWN, createdAt: 2, model: "claude-sonnet-4-5",
    turnStats: { version: 1, startedAt: 0, finishedAt: 8000, usage: { input: 900, output: 420, cacheRead: 0, cacheWrite: 0, total: 1320, requests: 1 } },
  },
];

export default function Story() {
  return <Transcript messages={messages} onFork={() => undefined} />;
}
