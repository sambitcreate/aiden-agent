// Reference story: an external Markdown image gated behind explicit user consent (rust/features/transcript/tests/view_capabilities.rs `image_consent_gating_respects_host_consent_and_shows_ts_copy`).
import * as React from "react";
import { Transcript, prompt } from "./fixtures.jsx";

const messages = [
  prompt("Show diagram"),
  {
    id: "reply-1",
    role: "assistant",
    content: "![Architecture](https://images.example/arch.png)",
    createdAt: 2,
  },
];

export default function Story() {
  return <Transcript messages={messages} />;
}
