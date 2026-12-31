import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import {
  hasPendingWorktreeDeletionJournals,
  hasSubagentStartupState,
  isEmptyChatMigrationCompleted,
} from "./startup-fast-path-checks.js";

async function makeTempUserData(prefix: string): Promise<string> {
  return fs.mkdtemp(path.join(os.tmpdir(), prefix));
}

test("hasSubagentStartupState skips empty or missing dirs and fails closed on entries or symlinks", async (t) => {
  const userData = await makeTempUserData("aiden-fastpath-subagent-");
  t.after(() => fs.rm(userData, { recursive: true, force: true }));

  assert.equal(await hasSubagentStartupState(userData), false);

  await fs.mkdir(path.join(userData, "subagent-runs"), { recursive: true });
  await fs.mkdir(path.join(userData, "subagent-runs-v2"), { recursive: true });
  await fs.mkdir(path.join(userData, "subagent-worktrees-meta"), { recursive: true });
  assert.equal(await hasSubagentStartupState(userData), false);

  const v2File = path.join(userData, "subagent-runs-v2", "runs.json");
  await fs.writeFile(v2File, "{}", "utf8");
  assert.equal(await hasSubagentStartupState(userData), true);
  await fs.unlink(v2File);
  assert.equal(await hasSubagentStartupState(userData), false);

  const metaFile = path.join(userData, "subagent-worktrees-meta", "subagent-worktrees.json");
  await fs.writeFile(metaFile, "{}", "utf8");
  assert.equal(await hasSubagentStartupState(userData), true);
  await fs.unlink(metaFile);

  await fs.rmdir(path.join(userData, "subagent-runs"));
  await fs.symlink(path.join(userData, "nonexistent-target"), path.join(userData, "subagent-runs"));
  assert.equal(await hasSubagentStartupState(userData), true);
});

test("isEmptyChatMigrationCompleted returns true only for safe regular complete receipts without recovery files", async (t) => {
  const userData = await makeTempUserData("aiden-fastpath-empty-chat-");
  t.after(() => fs.rm(userData, { recursive: true, force: true }));

  const marker = path.join(userData, "empty-workspace-chats-migration-v1.json");
  assert.equal(await isEmptyChatMigrationCompleted(userData), false);

  await fs.writeFile(marker, "{corrupt", "utf8");
  assert.equal(await isEmptyChatMigrationCompleted(userData), false);

  await fs.writeFile(marker, JSON.stringify({ version: 1, pending: [], complete: false }), "utf8");
  assert.equal(await isEmptyChatMigrationCompleted(userData), false);

  await fs.writeFile(
    marker,
    JSON.stringify({ version: 1, pending: ["chat-1"], complete: true }),
    "utf8",
  );
  assert.equal(await isEmptyChatMigrationCompleted(userData), false);

  await fs.writeFile(marker, JSON.stringify({ version: 1, pending: [], complete: true }), "utf8");
  assert.equal(await isEmptyChatMigrationCompleted(userData), true);

  const held = path.join(
    userData,
    ".empty-workspace-chats-migration-v1.json.absent.11111111-1111-4111-8111-111111111111.held",
  );
  await fs.writeFile(held, "{}", "utf8");
  assert.equal(await isEmptyChatMigrationCompleted(userData), false);
  await fs.unlink(held);
  assert.equal(await isEmptyChatMigrationCompleted(userData), true);

  const externalTarget = path.join(userData, "target.json");
  await fs.writeFile(
    externalTarget,
    JSON.stringify({ version: 1, pending: [], complete: true }),
    "utf8",
  );
  await fs.unlink(marker);
  await fs.symlink(externalTarget, marker);
  assert.equal(await isEmptyChatMigrationCompleted(userData), false);
});

test("hasPendingWorktreeDeletionJournals detects root, managed, and unsafe states fail-closed", async (t) => {
  const userData = await makeTempUserData("aiden-fastpath-worktree-");
  t.after(() => fs.rm(userData, { recursive: true, force: true }));

  assert.equal(await hasPendingWorktreeDeletionJournals(userData, []), false);

  const repoDir = path.join(userData, "worktrees", "repo-a");
  await fs.mkdir(repoDir, { recursive: true });
  assert.equal(await hasPendingWorktreeDeletionJournals(userData, []), false);

  const journalFile = path.join(repoDir, ".aiden-removing-deadbeef.json");
  await fs.writeFile(journalFile, "{}", "utf8");
  assert.equal(await hasPendingWorktreeDeletionJournals(userData, []), true);
  await fs.unlink(journalFile);
  assert.equal(await hasPendingWorktreeDeletionJournals(userData, []), false);

  const customWorktreeParent = path.join(userData, "custom-worktrees");
  await fs.mkdir(customWorktreeParent, { recursive: true });
  const workspace = {
    managedWorktree: {
      worktreePath: path.join(customWorktreeParent, "wt-1"),
      worktreeGitDir: path.join(userData, "git-meta", "wt-1"),
      ownershipToken: "tok-1",
    },
  };
  assert.equal(await hasPendingWorktreeDeletionJournals(userData, [workspace]), false);

  await fs.writeFile(path.join(customWorktreeParent, ".aiden-removing-tok-1.json"), "{}", "utf8");
  assert.equal(await hasPendingWorktreeDeletionJournals(userData, [workspace]), true);
});
