// Reference story: composer footer workspace-approvals chip with its menu open (rust/features/composer/tests/parity `composer.rs`).
import * as React from "react";
import { ComposerCase, WORKSPACES } from "./fixtures.jsx";

const customWorkspace = { ...WORKSPACES[1], approvalMode: "auto" };

export default function Story() {
  return (
    <ComposerCase
      workspace={customWorkspace}
      workspaces={[WORKSPACES[0], customWorkspace, ...WORKSPACES.slice(2)]}
      onChangeApprovals={async () => undefined}
    />
  );
}
