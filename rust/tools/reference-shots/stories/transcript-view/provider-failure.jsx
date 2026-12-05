// Reference story: a reply that failed after retrying, with its actions (golden `provider-failure`).
import * as React from "react";
import { Transcript, prompt } from "./fixtures.jsx";

const messages = [
  prompt("Summarize the thread."),
  { id: "assistant-1", role: "assistant", content: "", createdAt: 2,
    providerFailure: { version: 1, category: "network", attempts: 2, retryExhausted: true } },
];

export default function Story() {
  return (
    <Transcript
      messages={messages}
      failureActions={{ messageId: "assistant-1", onAction: () => undefined, onSwitchModel: () => undefined }}
    />
  );
}
