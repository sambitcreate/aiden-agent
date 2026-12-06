// Reference story: a pending shell command approval card with explanation and tags (rust/features/approvals/tests/golden `approval-card-command`).
import * as React from "react";
import { ChatApprovalCard } from "../../../../../renderer/components/chat-approval-card";
import { toolApprovalPreview } from "../../../../../renderer/shared/tool-approval-preview";
import { ApprovalCase } from "./fixtures.jsx";

const pending = {
  approvalId: "a1",
  toolCallId: "call-1",
  toolName: "run_command",
  summary: "Run the test suite",
  preview: toolApprovalPreview("run_command", { command: "npm test -- --watch=false" }),
  scopes: ["once", "chat", "workspace"],
  reading: {
    explanation: "Runs the project's tests once.",
    tags: [{ label: "Runs scripts", tone: "neutral" }],
  },
};

export default function Story() {
  return (
    <ApprovalCase>
      <ChatApprovalCard pending={pending} deciding={false} onDecide={() => undefined} />
    </ApprovalCase>
  );
}
