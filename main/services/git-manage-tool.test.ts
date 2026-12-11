import assert from "node:assert/strict";
import test from "node:test";
import { createAidenGitTool, gitManageRequiresApproval } from "./git-manage-tool.js";

test("aiden_git classifies approval tiers, rejects path traversal, and blocks writes when read-only", async () => {
  assert.equal(gitManageRequiresApproval({ action: "status" }), false);
  assert.equal(gitManageRequiresApproval({ action: "diff" }), false);
  assert.equal(gitManageRequiresApproval({ action: "commit" }), "mutate");
  assert.equal(gitManageRequiresApproval({ action: "push" }), "explicit");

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
