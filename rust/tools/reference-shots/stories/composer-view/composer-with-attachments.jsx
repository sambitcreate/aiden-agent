// Reference story: composer with staged text and image attachments (rust/features/composer/tests/golden `composer-with-attachments`).
import * as React from "react";
import { seedComposerAttachments } from "../../../../../renderer/lib/composer-draft-store";
import { ComposerCase, PNG } from "./fixtures.jsx";

const attachments = [
  { id: "a1", name: "notes.txt", mimeType: "text/plain", kind: "text", size: 2048, text: "notes" },
  { id: "a2", name: "screenshot.png", mimeType: "image/png", kind: "image", size: 2048, data: PNG },
];

export default function Story() {
  React.useMemo(() => {
    seedComposerAttachments("chat-1", attachments);
  }, []);
  return <ComposerCase initialText="What changed here?" />;
}
