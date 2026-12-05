// Reference story: a prompt with an image and a file attachment (golden `image`).
import * as React from "react";
import { PNG, Transcript } from "./fixtures.jsx";

const messages = [
  {
    id: "user-1", role: "user", content: "What is in this screenshot?", createdAt: 1,
    attachments: [
      { id: "shot", name: "screenshot.png", mimeType: "image/png", kind: "image", size: 2048, data: PNG },
      { id: "notes", name: "notes.txt", mimeType: "text/plain", kind: "text", size: 512, data: "bm90ZXM=" },
    ],
  },
  { id: "assistant-1", role: "assistant", content: "A settings window with the Appearance pane open.", createdAt: 2 },
];

export default function Story() {
  return <Transcript messages={messages} />;
}
