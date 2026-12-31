import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import { createSubagentWorktreeManager } from "./subagent-worktree-manager.js";
import { createTempGitRepo } from "./subagent-worktree-test-support.js";

test(
  "on Linux a subagent worktree is allocated without .worktreeinclude copies",
  { skip: process.platform !== "linux" },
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
      // `.worktreeinclude` provisioning needs the macOS file-transfer helper; elsewhere
      // the worktree is still allocated, just without the ignored file.
      await assert.rejects(readFile(join(clean.worktreeRoot, "local.env"), "utf8"), {
        code: "ENOENT",
      });
      await manager.finalizeWorktree("run-clean-1");
    } finally {
      await env.cleanup();
    }
  },
);
