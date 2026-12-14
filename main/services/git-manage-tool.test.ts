import assert from "node:assert/strict";
import test from "node:test";
import { workspaceGateAction, workspaceMacClass } from "./approval-gate/workspace-tool-approval.js";
import { summarizeToolCall } from "./coding-tools.js";
import {
  AIDEN_GIT_TOOL_NAME,
  createAidenGitTool,
  gitManageRequiresApproval,
} from "./git-manage-tool.js";

test("aiden_git classifies approval tiers, rejects path traversal, and blocks writes when read-only", async () => {
  assert.equal(gitManageRequiresApproval({ action: "status" }), false);
  assert.equal(gitManageRequiresApproval({ action: "diff" }), false);
  assert.equal(gitManageRequiresApproval({ action: "commit" }), "mutate");
  assert.equal(gitManageRequiresApproval({ action: "push" }), "explicit");

  // Hook-executing git mutations classify as "shell" (never "files"), preventing files-only RCE via .githooks.
  for (const action of ["commit", "checkout", "create_branch", "push"]) {
    assert.equal(workspaceMacClass(AIDEN_GIT_TOOL_NAME, { action }), "shell");
  }
  assert.equal(workspaceMacClass(AIDEN_GIT_TOOL_NAME, { action: "status" }), undefined);

  const filesOnlyGate = workspaceGateAction({
    toolName: AIDEN_GIT_TOOL_NAME,
    args: { action: "commit", message: "test" },
    permission: "ask",
    approval: { mode: "ask", macGrants: new Set(["files"]) },
  });
  assert.equal(filesOnlyGate.macClass, "shell");
  assert.equal(filesOnlyGate.macGranted, undefined);

  // Approval summaries pin branch, remote, head, stageAll, and commit message.
  const pushSummary = summarizeToolCall(AIDEN_GIT_TOOL_NAME, {
    action: "push",
    branch: "feat/security",
    remote: "origin",
    expectedHead: "abcdef0123456789",
    setUpstream: true,
  });
  assert.match(pushSummary, /feat\/security/u);
  assert.match(pushSummary, /origin/u);
  assert.match(pushSummary, /abcdef012345/u);
  assert.match(pushSummary, /set upstream/u);

  const commitSummary = summarizeToolCall(AIDEN_GIT_TOOL_NAME, {
    action: "commit",
    stageAll: false,
    branch: "feat/security",
    message: "Fix hook classification",
  });
  assert.match(commitSummary, /staged changes only/u);
  assert.match(commitSummary, /runs repository hooks/u);
  assert.match(commitSummary, /Fix hook classification/u);

  const tool = createAidenGitTool({
    canMutate: false,
    port: {
      status: async () => ({
        branch: "main",
        ahead: 0,
        behind: 0,
        staged: [],
        unstaged: [],
        untracked: [],
      }),
      diff: async ({ path }) => ({ path, diff: "a".repeat(20_000) }),
      branches: async () => ["main"],
      compare: async (baseRef) => ({ baseRef, ahead: 0, behind: 0, files: [] }),
      createBranch: async (branch) => ({ branch }),
      checkout: async (branch) => ({ branch }),
      commit: async () => ({ commitSha: "1234567", summary: "ok" }),
      push: async () => ({ pushed: true, summary: "pushed" }),
    },
  });

  // Diff rejects parent traversal and truncates overly long diffs.
  await assert.rejects(
    tool.execute("g1", { action: "diff", path: "../secret.env" }, undefined, undefined),
    /Invalid workspace-relative path/u,
  );
  const diffOut = JSON.parse(
    (
      (await tool.execute("g2", { action: "diff", path: "src/app.ts" }, undefined, undefined))
        .content[0] as { text: string }
    ).text,
  );
  assert.equal(diffOut.truncated, true);
  assert.equal(diffOut.diff.length, 16_000);

  // Mutations rejected in read-only mode.
  await assert.rejects(
    tool.execute("g3", { action: "commit", message: "test" }, undefined, undefined),
    /read-only/u,
  );
});
