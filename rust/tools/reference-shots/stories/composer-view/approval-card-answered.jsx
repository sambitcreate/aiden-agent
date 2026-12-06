// Reference story: an answered approval card collapsed to its status line (rust/features/approvals/tests/golden `approval-card-answered`).
import * as React from "react";
import { ApprovalStatusLine } from "../../../../../renderer/components/approval-card-parts";
import { ApprovalCase } from "./fixtures.jsx";

export default function Story() {
  return (
    <ApprovalCase>
      <ApprovalStatusLine status={{ decision: "allow" }} />
    </ApprovalCase>
  );
}
