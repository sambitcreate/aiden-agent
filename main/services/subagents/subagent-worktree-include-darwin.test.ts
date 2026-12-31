import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import { createSubagentWorktreeManager } from "./subagent-worktree-manager.js";
import { createTempGitRepo } from "./subagent-worktree-test-support.js";

test(
  "a darwin subagent worktree provisions its .worktreeinclude copies",
  { skip: process.platform !== "darwin" },
  async () => {
    const env = await createTempGitRepo();
    try {
      const manager = createSubagentWorktreeManager({
        resolveRegistryDirectory: async () => env.registryDir,
        resolveWorktreeRoot: async () => env.worktreesRoot,
      });
      const clean = await manager.allocateForRun({
        runId: "run-clean-1",
        chatId: "chat-1",
        workspace: env.workspace,
      });
      assert.equal(
        await readFile(join(clean.worktreeRoot, "local.env"), "utf8"),
        "SECRET_FIXTURE=1\n",
      );
      await manager.finalizeWorktree("run-clean-1");
    } finally {
      await env.cleanup();
    }
  },
);
