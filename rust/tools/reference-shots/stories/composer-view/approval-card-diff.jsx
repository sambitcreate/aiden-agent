// Reference story: a pending file edit approval card with diff preview (rust/features/approvals/tests/golden `approval-card-diff`).
import * as React from "react";
import { ChatApprovalCard } from "../../../../../renderer/components/chat-approval-card";
import { toolApprovalPreview } from "../../../../../renderer/shared/tool-approval-preview";
import { ApprovalCase } from "./fixtures.jsx";

const pending = {
  approvalId: "a2",
  toolCallId: "call-2",
  toolName: "edit_file",
  summary: "Edit src/app.ts",
  preview: toolApprovalPreview("edit_file", {
    path: "src/app.ts",
    old_string: "const port = 3000;",
    new_string: "const port = 8080;",
  }),
};

export default function Story() {
  return (
    <ApprovalCase>
      <ChatApprovalCard pending={pending} deciding={false} onDecide={() => undefined} />
    </ApprovalCase>
  );
}
