// Reference story: composer with a pending approval card docked in the slot above it (rust/features/composer/tests/golden `composer-approval-slot`).
import * as React from "react";
import { ChatApprovalCard } from "../../../../../renderer/components/chat-approval-card";
import { toolApprovalPreview } from "../../../../../renderer/shared/tool-approval-preview";
import { ComposerCase } from "./fixtures.jsx";

const pending = {
  approvalId: "slot-1",
  toolCallId: "call-slot-1",
  toolName: "run_command",
  summary: "Run command: npm test",
  preview: toolApprovalPreview("run_command", { command: "npm test" }),
  scopes: ["once", "chat"],
};

export default function Story() {
  return (
    <ComposerCase
      above={
        // The chat pane's dock block around the card (chat-pane.tsx `EventPresence`).
        <div className="aiden-dock-inset chat-content-column flex min-h-0 flex-col pb-2">
          <ChatApprovalCard pending={pending} deciding={false} onDecide={() => undefined} />
        </div>
      }
    />
  );
}
