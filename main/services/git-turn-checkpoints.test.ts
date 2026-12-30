import assert from "node:assert/strict";
import { execFile, execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { promisify } from "node:util";
import test from "node:test";
import {
  gitCaptureManagedWorktreeSnapshot,
  gitCaptureTurnCheckpoint,
  gitDiffTurnCheckpoints,
  gitPruneTurnCheckpoints,
  gitRestoreTurnCheckpoint,
  turnCheckpointChatRefPrefix,
  turnCheckpointRef,
} from "./git.js";
import {
  capturePostTurnCheckpointAndPrune,
  capturePreTurnCheckpoint,
  listChatTurnCheckpoints,
  pruneDeletedChatCheckpoints,
  rollbackChatTurnCheckpoint,
} from "./git-turn-checkpoints.js";
import type { Workspace } from "../../renderer/shared/ipc-workspace-git-contracts.js";
import type { Chat } from "./types.js";

const execFileAsync = promisify(execFile);

const GIT_ENV: NodeJS.ProcessEnv = {
  ...process.env,
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_CONFIG_SYSTEM: "/dev/null",
  GIT_AUTHOR_NAME: "Test User",
  GIT_AUTHOR_EMAIL: "test@example.com",
  GIT_COMMITTER_NAME: "Test User",
  GIT_COMMITTER_EMAIL: "test@example.com",
};

async function git(cwd: string, args: readonly string[]): Promise<string> {
  const { stdout } = await execFileAsync("git", [...args], { cwd, env: GIT_ENV });
  return stdout.trim();
}

async function initTempRepo(): Promise<{ dir: string; cleanup: () => Promise<void> }> {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-turn-ckpt-"));
  await git(dir, ["init", "-b", "main"]);
  await fs.writeFile(path.join(dir, "README.md"), "# Demo\ninitial line\n", "utf8");
  await fs.writeFile(path.join(dir, ".gitignore"), "ignored.log\n", "utf8");
  await git(dir, ["add", "."]);
  await git(dir, ["commit", "-m", "Initial commit"]);
  return {
    dir,
    cleanup: () => fs.rm(dir, { recursive: true, force: true }),
  };
}

test("clean-HEAD fast path skips staging and records pre/post refs without altering git status or branches", async (t) => {
  const repo = await initTempRepo();
  t.after(() => repo.cleanup());

  const headBefore = await git(repo.dir, ["rev-parse", "HEAD"]);
  const branchBefore = await git(repo.dir, ["branch", "--show-current"]);

  // Clean worktree uses clean-HEAD fast path.
  const pre = await gitCaptureTurnCheckpoint(repo.dir, "chat-1", "turn-1", "pre");
  assert.equal(pre.usedCleanHeadFastPath, true);
  assert.equal(pre.commit, headBefore);
  assert.equal(pre.ref, turnCheckpointRef("chat-1", "turn-1", "pre"));
  assert.equal(await git(repo.dir, ["status", "--porcelain"]), "");

  // Simulate user having a staged change before turn edits — verify capture never alters index.
  await fs.writeFile(
    path.join(repo.dir, "README.md"),
    "# Demo\ninitial line\nedited by turn\n",
    "utf8",
  );
  await fs.writeFile(path.join(repo.dir, "new-file.ts"), "export const answer = 42;\n", "utf8");

  const post = await gitCaptureTurnCheckpoint(repo.dir, "chat-1", "turn-1", "post");
  assert.equal(post.usedCleanHeadFastPath, false);
  assert.notEqual(post.commit, headBefore);
  assert.equal(post.ref, turnCheckpointRef("chat-1", "turn-1", "post"));

  // Real branch, HEAD, and index are untouched.
  assert.equal(await git(repo.dir, ["rev-parse", "HEAD"]), headBefore);
  assert.equal(await git(repo.dir, ["branch", "--show-current"]), branchBefore);
  assert.equal(await git(repo.dir, ["diff", "--cached", "--name-only"]), "");

  const diff = await gitDiffTurnCheckpoints(repo.dir, {
    chatId: "chat-1",
    turnId: "turn-1",
    preRef: pre.ref,
    postRef: post.ref,
    preHead: pre.head,
    postHead: post.head,
  });
  assert.equal(diff.summary.fileCount, 2);
  assert.equal(diff.truncated, false);
  assert.match(diff.patch, /edited by turn/u);
  assert.match(diff.patch, /export const answer = 42;/u);
});

test("capture preserves existing user staged changes in real index", async (t) => {
  const repo = await initTempRepo();
  t.after(() => repo.cleanup());

  await fs.writeFile(path.join(repo.dir, "staged.txt"), "staged content\n", "utf8");
  await git(repo.dir, ["add", "staged.txt"]);
  const stagedBefore = await git(repo.dir, ["diff", "--cached"]);

  const pre = await gitCaptureTurnCheckpoint(repo.dir, "chat-staged", "turn-1", "pre");
  assert.equal(pre.usedCleanHeadFastPath, false);

  const stagedAfter = await git(repo.dir, ["diff", "--cached"]);
  assert.equal(stagedAfter, stagedBefore);
});

test("diffTurnCheckpoints enforces byte cap and supports reverse patch output", async (t) => {
  const repo = await initTempRepo();
  t.after(() => repo.cleanup());

  const pre = await gitCaptureTurnCheckpoint(repo.dir, "chat-cap", "turn-1", "pre");
  const largePayload = Array.from({ length: 400 }, (_, i) => `line-${i}-${"x".repeat(40)}`).join(
    "\n",
  );
  await fs.writeFile(path.join(repo.dir, "big.txt"), `${largePayload}\n`, "utf8");
  const post = await gitCaptureTurnCheckpoint(repo.dir, "chat-cap", "turn-1", "post");

  const capped = await gitDiffTurnCheckpoints(repo.dir, {
    chatId: "chat-cap",
    turnId: "turn-1",
    preRef: pre.ref,
    postRef: post.ref,
    maxBytes: 1_024,
  });
  assert.equal(capped.truncated, true);
  assert.ok(Buffer.byteLength(capped.patch, "utf8") <= 1_024);

  const reverse = await gitDiffTurnCheckpoints(repo.dir, {
    chatId: "chat-cap",
    turnId: "turn-1",
    preRef: pre.ref,
    postRef: post.ref,
    reverse: true,
    maxBytes: 4_096,
  });
  assert.match(reverse.patch, /^-line-0-/mu);
});

test("diffTurnCheckpoints excludes unrelated Git imports when HEAD switches to a non-descendant commit", async (t) => {
  const repo = await initTempRepo();
  t.after(() => repo.cleanup());

  // Create a sibling branch with an unrelated file.
  await git(repo.dir, ["checkout", "-b", "other"]);
  await fs.writeFile(
    path.join(repo.dir, "imported-from-other-branch.txt"),
    "branch content\n",
    "utf8",
  );
  await git(repo.dir, ["add", "."]);
  await git(repo.dir, ["commit", "-m", "Other branch commit"]);
  await git(repo.dir, ["checkout", "main"]);
  // Advance main so `other` is not a descendant of `main`.
  await fs.writeFile(path.join(repo.dir, "main-only.txt"), "main content\n", "utf8");
  await git(repo.dir, ["add", "."]);
  await git(repo.dir, ["commit", "-m", "Main commit"]);

  const pre = await gitCaptureTurnCheckpoint(repo.dir, "chat-import", "turn-1", "pre");
  // Simulate branch switch during turn + one actual local edit.
  await git(repo.dir, ["checkout", "other"]);
  await fs.writeFile(path.join(repo.dir, "turn-local.txt"), "local edit\n", "utf8");
  const post = await gitCaptureTurnCheckpoint(repo.dir, "chat-import", "turn-1", "post");

  const diff = await gitDiffTurnCheckpoints(repo.dir, {
    chatId: "chat-import",
    turnId: "turn-1",
    preRef: pre.ref,
    postRef: post.ref,
    preHead: pre.head,
    postHead: post.head,
  });
  assert.equal(diff.headChanged, true);
  assert.ok(diff.excludedImportFileCount >= 1);
  assert.deepEqual(
    diff.files.map((file) => file.path),
    ["turn-local.txt"],
  );
});

test("restoreTurnCheckpoint restores tracked and untracked non-ignored files while preserving ignored files", async (t) => {
  const repo = await initTempRepo();
  t.after(() => repo.cleanup());

  await fs.writeFile(path.join(repo.dir, "ignored.log"), "keep ignored\n", "utf8");
  const pre = await gitCaptureTurnCheckpoint(repo.dir, "chat-restore", "turn-1", "pre");

  // Mutate tracked file, add untracked nested file, and delete tracked file.
  await fs.writeFile(path.join(repo.dir, "README.md"), "corrupted by agent\n", "utf8");
  await fs.mkdir(path.join(repo.dir, "nested", "dir"), { recursive: true });
  await fs.writeFile(path.join(repo.dir, "nested", "dir", "created.ts"), "export {};\n", "utf8");
  await gitCaptureTurnCheckpoint(repo.dir, "chat-restore", "turn-1", "post");

  await gitRestoreTurnCheckpoint(repo.dir, pre.ref);

  assert.equal(
    await fs.readFile(path.join(repo.dir, "README.md"), "utf8"),
    "# Demo\ninitial line\n",
  );
  await assert.rejects(() => fs.access(path.join(repo.dir, "nested", "dir", "created.ts")));
  assert.equal(await fs.readFile(path.join(repo.dir, "ignored.log"), "utf8"), "keep ignored\n");
});

test("pruneTurnCheckpoints enforces retention count and removes all refs on chat deletion", async (t) => {
  const repo = await initTempRepo();
  t.after(() => repo.cleanup());

  for (let i = 1; i <= 4; i += 1) {
    const pre = await capturePreTurnCheckpoint(repo.dir, "chat-prune", `turn-${i}`);
    await fs.writeFile(path.join(repo.dir, "README.md"), `# Demo\niteration ${i}\n`, "utf8");
    await capturePostTurnCheckpointAndPrune(repo.dir, "chat-prune", `turn-${i}`, pre, {
      retentionCount: 2,
    });
  }

  // Wait briefly for best-effort prune, then run explicit prune to assert deterministic state.
  await gitPruneTurnCheckpoints(repo.dir, "chat-prune", { retentionCount: 2 });
  const prefix = turnCheckpointChatRefPrefix("chat-prune");
  const remaining = (await git(repo.dir, ["for-each-ref", "--format=%(refname)", prefix]))
    .split("\n")
    .filter(Boolean);
  assert.ok(remaining.length <= 4, `expected at most 2 turns (4 refs), got ${remaining.length}`);

  await pruneDeletedChatCheckpoints(repo.dir, "chat-prune");
  const afterDelete = (await git(repo.dir, ["for-each-ref", "--format=%(refname)", prefix]))
    .split("\n")
    .filter(Boolean);
  assert.deepEqual(afterDelete, []);
});

test("restoreTurnCheckpoint preserves real .git/index byte-for-byte including staged new files", async (t) => {
  const repo = await initTempRepo();
  t.after(() => repo.cleanup());

  await fs.writeFile(path.join(repo.dir, "staged-before.txt"), "keep staged\n", "utf8");
  await git(repo.dir, ["add", "staged-before.txt"]);

  const pre = await gitCaptureTurnCheckpoint(repo.dir, "chat-idx", "turn-1", "pre");
  await fs.writeFile(path.join(repo.dir, "turn-added.txt"), "added in turn\n", "utf8");
  await git(repo.dir, ["add", "turn-added.txt"]);
  const post = await gitCaptureTurnCheckpoint(repo.dir, "chat-idx", "turn-1", "post");

  const indexPath = path.join(repo.dir, ".git", "index");
  const indexBefore = await fs.readFile(indexPath);

  const restored = await gitRestoreTurnCheckpoint(repo.dir, pre.ref, {
    expectedPostRef: post.ref,
    expectedPostHead: post.head,
  });
  assert.equal(restored.restored, true);

  const indexAfter = await fs.readFile(indexPath);
  assert.deepEqual(indexAfter, indexBefore);
  await assert.rejects(() => fs.access(path.join(repo.dir, "turn-added.txt")));
  assert.equal(
    await fs.readFile(path.join(repo.dir, "staged-before.txt"), "utf8"),
    "keep staged\n",
  );
});

test("rollbackChatTurnCheckpoint blocks when worktree or HEAD diverges after turn and preserves user edits", async (t) => {
  const repo = await initTempRepo();
  t.after(() => repo.cleanup());

  const head = await git(repo.dir, ["rev-parse", "HEAD"]);
  const workspace: Workspace = {
    id: "ws-wt-1",
    name: "wt-1",
    folderPath: repo.dir,
    permission: "full",
    createdAt: 1,
    updatedAt: 1,
    managedWorktree: {
      repositoryPath: repo.dir,
      worktreePath: repo.dir,
      branch: "main",
      createdFromHead: head,
    },
  };

  const pre = await capturePreTurnCheckpoint(repo.dir, "chat-diverge", "turn-1");
  await fs.writeFile(path.join(repo.dir, "README.md"), "# Demo\nchanged by turn 1\n", "utf8");
  const summary = await capturePostTurnCheckpointAndPrune(repo.dir, "chat-diverge", "turn-1", pre);
  assert.ok(summary);

  // User makes an uncommitted edit after the turn settled.
  await fs.writeFile(path.join(repo.dir, "user-work.txt"), "precious user work\n", "utf8");

  const chat: Chat = {
    id: "chat-diverge",
    title: "Test",
    workspaceId: workspace.id,
    createdAt: 1,
    updatedAt: 1,
    messages: [
      {
        id: "msg-1",
        role: "assistant",
        content: "Done",
        createdAt: 2,
        turnCheckpoint: summary,
      },
    ],
  };

  let markedRolledBack = false;
  const chatStore = {
    async get(id: string) {
      return id === chat.id ? chat : null;
    },
    async markTurnCheckpointRolledBack() {
      markedRolledBack = true;
      return chat;
    },
  };

  const result = await rollbackChatTurnCheckpoint(
    repo.dir,
    workspace,
    { chatId: chat.id, turnId: "turn-1" },
    {
      chatStore,
      safety: {
        isChatBusy: () => false,
        listWorkspaces: async () => [workspace],
        listChats: async () => [],
        readChat: async () => null,
        listActiveSubagentRuns: async () => [],
      },
    },
  );

  assert.equal(result.ok, false);
  assert.equal(result.blocked?.reason, "worktree_diverged");
  assert.equal(markedRolledBack, false);
  assert.equal(
    await fs.readFile(path.join(repo.dir, "user-work.txt"), "utf8"),
    "precious user work\n",
  );
  assert.equal(
    await fs.readFile(path.join(repo.dir, "README.md"), "utf8"),
    "# Demo\nchanged by turn 1\n",
  );

  // Removing the post-turn edit allows rollback to succeed cleanly.
  await fs.rm(path.join(repo.dir, "user-work.txt"));
  const retry = await rollbackChatTurnCheckpoint(
    repo.dir,
    workspace,
    { chatId: chat.id, turnId: "turn-1" },
    {
      chatStore,
      safety: {
        isChatBusy: () => false,
        listWorkspaces: async () => [workspace],
        listChats: async () => [],
        readChat: async () => null,
        listActiveSubagentRuns: async () => [],
      },
    },
  );
  assert.equal(retry.ok, true);
  assert.equal(markedRolledBack, true);
  assert.equal(
    await fs.readFile(path.join(repo.dir, "README.md"), "utf8"),
    "# Demo\ninitial line\n",
  );
});

test("listChatTurnCheckpoints omits pruned refs and enforces workspace binding", async (t) => {
  const repo = await initTempRepo();
  t.after(() => repo.cleanup());

  const summaries = [];
  for (let i = 1; i <= 3; i += 1) {
    const pre = await capturePreTurnCheckpoint(repo.dir, "chat-list", `turn-${i}`);
    await fs.writeFile(path.join(repo.dir, "README.md"), `# Demo\nturn ${i}\n`, "utf8");
    const summary = await capturePostTurnCheckpointAndPrune(
      repo.dir,
      "chat-list",
      `turn-${i}`,
      pre,
      { retentionCount: 1 },
    );
    assert.ok(summary);
    summaries.push(summary);
  }
  await gitPruneTurnCheckpoints(repo.dir, "chat-list", { retentionCount: 1 });

  const chat: Chat = {
    id: "chat-list",
    title: "Test",
    workspaceId: "ws-owner",
    createdAt: 1,
    updatedAt: 1,
    messages: summaries.map((summary, index) => ({
      id: `msg-${index + 1}`,
      role: "assistant" as const,
      content: `Turn ${index + 1}`,
      createdAt: index + 2,
      turnCheckpoint: summary,
    })),
  };

  const listed = await listChatTurnCheckpoints(
    repo.dir,
    "chat-list",
    { get: async () => chat },
    "ws-owner",
  );
  assert.equal(listed.isRepo, true);
  assert.equal(listed.checkpoints.length, 1);

  const wrongWorkspace = await listChatTurnCheckpoints(
    repo.dir,
    "chat-list",
    { get: async () => chat },
    "ws-other",
  );
  assert.deepEqual(wrongWorkspace.checkpoints, []);
});

async function expectedReadTreeBaselineOid(cwd: string): Promise<string> {
  const tempDir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-ckpt-baseline-"));
  const tempIndex = path.join(tempDir, "index");
  const env = { ...GIT_ENV, GIT_INDEX_FILE: tempIndex };
  try {
    let head = "";
    try {
      const { stdout } = await execFileAsync("git", ["rev-parse", "--verify", "HEAD"], {
        cwd,
        env,
      });
      head = stdout.trim();
    } catch {
      head = "";
    }
    if (head) {
      await execFileAsync("git", ["read-tree", head], { cwd, env });
    } else {
      await execFileAsync("git", ["read-tree", "--empty"], { cwd, env });
    }
    await execFileAsync("git", ["add", "-A", "--", "."], { cwd, env });
    const { stdout } = await execFileAsync("git", ["write-tree"], { cwd, env });
    return stdout.trim();
  } finally {
    await fs.rm(tempDir, { recursive: true, force: true });
  }
}

function seedCheckpointRefs(cwd: string, refs: readonly string[], targetOid: string): void {
  const input = refs.map((ref) => `update ${ref}\u0000${targetOid}\u0000\u0000`).join("");
  execFileSync("git", ["update-ref", "--stdin", "-z"], {
    cwd,
    env: GIT_ENV,
    input,
    stdio: ["pipe", "pipe", "pipe"],
  });
}

test("pruneTurnCheckpoints handles 0 refs, 1 ref, 120 batched refs, and idempotent re-prunes", async (t) => {
  const repo = await initTempRepo();
  t.after(() => repo.cleanup());
  const head = await git(repo.dir, ["rev-parse", "HEAD"]);

  // 0 refs
  const empty = await gitPruneTurnCheckpoints(repo.dir, "chat-empty", { removeAll: true });
  assert.equal(empty.deletedRefs, 0);

  // 1 ref
  const singleRef = turnCheckpointRef("chat-one", "turn-1", "pre");
  seedCheckpointRefs(repo.dir, [singleRef], head);
  const one = await gitPruneTurnCheckpoints(repo.dir, "chat-one", { removeAll: true });
  assert.equal(one.deletedRefs, 1);
  assert.equal(
    await git(repo.dir, [
      "for-each-ref",
      "--format=%(refname)",
      turnCheckpointChatRefPrefix("chat-one"),
    ]),
    "",
  );

  // 120 refs (batched via git update-ref --stdin -z)
  const manyRefs = Array.from({ length: 120 }, (_, i) =>
    turnCheckpointRef(
      "chat-many",
      `turn-${String(i).padStart(4, "0")}`,
      i % 2 === 0 ? "pre" : "post",
    ),
  );
  seedCheckpointRefs(repo.dir, manyRefs, head);
  const many = await gitPruneTurnCheckpoints(repo.dir, "chat-many", { removeAll: true });
  assert.equal(many.deletedRefs, 120);
  assert.equal(
    await git(repo.dir, [
      "for-each-ref",
      "--format=%(refname)",
      turnCheckpointChatRefPrefix("chat-many"),
    ]),
    "",
  );

  // Idempotent when refs were already deleted concurrently
  const alreadyGone = await gitPruneTurnCheckpoints(repo.dir, "chat-many", { removeAll: true });
  assert.equal(alreadyGone.deletedRefs, 0);
});

test("pruneTurnCheckpoints falls back to per-ref deletion when a single ref in a batch is locked", async (t) => {
  const repo = await initTempRepo();
  t.after(() => repo.cleanup());
  const head = await git(repo.dir, ["rev-parse", "HEAD"]);

  const refs = Array.from({ length: 6 }, (_, i) =>
    turnCheckpointRef("chat-locked", `turn-${i}`, "pre"),
  );
  seedCheckpointRefs(repo.dir, refs, head);

  // Lock one loose ref so the batched transaction aborts, forcing per-ref fallback.
  const lockedRef = refs[2]!;
  const lockPath = path.join(repo.dir, ".git", `${lockedRef}.lock`);
  await fs.writeFile(lockPath, "", "utf8");
  t.after(() => fs.rm(lockPath, { force: true }));

  const pruned = await gitPruneTurnCheckpoints(repo.dir, "chat-locked", { removeAll: true });
  assert.equal(pruned.deletedRefs, 5);

  const remaining = (
    await git(repo.dir, [
      "for-each-ref",
      "--format=%(refname)",
      turnCheckpointChatRefPrefix("chat-locked"),
    ])
  )
    .split("\n")
    .filter(Boolean);
  assert.deepEqual(remaining, [lockedRef]);
});

test("captureTurnCheckpoint matches clean read-tree HEAD bit-for-bit across dirty, staged, renamed, deleted, and ignored-index states", async (t) => {
  const repo = await initTempRepo();
  t.after(() => repo.cleanup());

  await fs.writeFile(path.join(repo.dir, "keep.txt"), "keep v1\n", "utf8");
  await fs.writeFile(path.join(repo.dir, "delete-me.txt"), "gone soon\n", "utf8");
  await fs.writeFile(path.join(repo.dir, "rename-me.txt"), "rename payload\n", "utf8");
  await fs.writeFile(path.join(repo.dir, "tracked-ignored.log"), "tracked before ignore\n", "utf8");
  await git(repo.dir, ["add", "."]);
  await git(repo.dir, ["commit", "-m", "Add baseline files"]);

  // 1. Mixed dirty + staged + renamed + deleted + untracked (non-ignored fast path)
  await fs.writeFile(path.join(repo.dir, "keep.txt"), "keep staged\n", "utf8");
  await git(repo.dir, ["add", "keep.txt"]);
  await fs.writeFile(path.join(repo.dir, "keep.txt"), "keep worktree v2\n", "utf8");
  await fs.writeFile(path.join(repo.dir, "staged-new.txt"), "staged new\n", "utf8");
  await git(repo.dir, ["add", "staged-new.txt"]);
  await fs.rm(path.join(repo.dir, "delete-me.txt"));
  await git(repo.dir, ["mv", "rename-me.txt", "renamed.txt"]);
  await fs.writeFile(path.join(repo.dir, "untracked.txt"), "untracked\n", "utf8");
  await fs.writeFile(path.join(repo.dir, "ignored.log"), "must stay ignored\n", "utf8");

  const indexBefore = await fs.readFile(path.join(repo.dir, ".git", "index"));
  const expectedMixed = await expectedReadTreeBaselineOid(repo.dir);
  const capturedMixed = await gitCaptureTurnCheckpoint(repo.dir, "chat-eq", "turn-mixed", "pre");
  assert.equal(capturedMixed.tree, expectedMixed);
  assert.deepEqual(await fs.readFile(path.join(repo.dir, ".git", "index")), indexBefore);

  // 2. Force-added gitignored file in real index must fall back and match read-tree HEAD (excluded)
  await git(repo.dir, ["add", "-f", "ignored.log"]);
  const expectedForceIgnored = await expectedReadTreeBaselineOid(repo.dir);
  const capturedForceIgnored = await gitCaptureTurnCheckpoint(
    repo.dir,
    "chat-eq",
    "turn-force-ignored",
    "pre",
  );
  assert.equal(capturedForceIgnored.tree, expectedForceIgnored);
  await git(repo.dir, ["rm", "--cached", "ignored.log"]);

  // 3. Tracked file newly ignored and unstaged via `git rm --cached` (still on disk)
  await fs.appendFile(path.join(repo.dir, ".gitignore"), "tracked-ignored.log\n", "utf8");
  await git(repo.dir, ["rm", "--cached", "tracked-ignored.log"]);
  const expectedTrackedIgnored = await expectedReadTreeBaselineOid(repo.dir);
  const capturedTrackedIgnored = await gitCaptureTurnCheckpoint(
    repo.dir,
    "chat-eq",
    "turn-tracked-ignored",
    "pre",
  );
  assert.equal(capturedTrackedIgnored.tree, expectedTrackedIgnored);
});

test("captureTurnCheckpoint falls back cleanly on assume-unchanged, skip-worktree, intent-to-add, v4, split-index, and sparse-checkout", async (t) => {
  const repo = await initTempRepo();
  t.after(() => repo.cleanup());

  await fs.mkdir(path.join(repo.dir, "sub"), { recursive: true });
  await fs.writeFile(path.join(repo.dir, "sub", "nested.txt"), "nested v1\n", "utf8");
  await git(repo.dir, ["add", "."]);
  await git(repo.dir, ["commit", "-m", "Add nested file"]);

  // assume-unchanged modified on disk
  await git(repo.dir, ["update-index", "--assume-unchanged", "README.md"]);
  await fs.writeFile(
    path.join(repo.dir, "README.md"),
    "# modified while assume-unchanged\n",
    "utf8",
  );
  await fs.writeFile(path.join(repo.dir, "dirty-trigger.txt"), "trigger dirty\n", "utf8");
  assert.equal(
    (await gitCaptureTurnCheckpoint(repo.dir, "chat-flags", "turn-au", "pre")).tree,
    await expectedReadTreeBaselineOid(repo.dir),
  );
  await git(repo.dir, ["update-index", "--no-assume-unchanged", "README.md"]);

  // skip-worktree modified on disk
  await git(repo.dir, ["update-index", "--skip-worktree", "README.md"]);
  await fs.writeFile(path.join(repo.dir, "README.md"), "# modified while skip-worktree\n", "utf8");
  assert.equal(
    (await gitCaptureTurnCheckpoint(repo.dir, "chat-flags", "turn-sw", "pre")).tree,
    await expectedReadTreeBaselineOid(repo.dir),
  );
  await git(repo.dir, ["update-index", "--no-skip-worktree", "README.md"]);

  // intent-to-add
  await fs.writeFile(path.join(repo.dir, "intent.txt"), "intent content\n", "utf8");
  await git(repo.dir, ["add", "-N", "intent.txt"]);
  assert.equal(
    (await gitCaptureTurnCheckpoint(repo.dir, "chat-flags", "turn-ita", "pre")).tree,
    await expectedReadTreeBaselineOid(repo.dir),
  );
  await git(repo.dir, ["reset", "HEAD", "--", "intent.txt"]);

  // index version 4 (valid fast path)
  await git(repo.dir, ["update-index", "--index-version=4"]);
  await fs.writeFile(path.join(repo.dir, "README.md"), "# modified on v4 index\n", "utf8");
  assert.equal(
    (await gitCaptureTurnCheckpoint(repo.dir, "chat-flags", "turn-v4", "pre")).tree,
    await expectedReadTreeBaselineOid(repo.dir),
  );

  // split-index fallback
  await git(repo.dir, ["update-index", "--split-index"]);
  await fs.writeFile(path.join(repo.dir, "README.md"), "# modified on split index\n", "utf8");
  assert.equal(
    (await gitCaptureTurnCheckpoint(repo.dir, "chat-flags", "turn-split", "pre")).tree,
    await expectedReadTreeBaselineOid(repo.dir),
  );
  await git(repo.dir, ["update-index", "--no-split-index"]);

  // sparse-checkout fallback
  await git(repo.dir, ["sparse-checkout", "init", "--cone"]);
  await fs.writeFile(path.join(repo.dir, "README.md"), "# modified on sparse checkout\n", "utf8");
  assert.equal(
    (await gitCaptureTurnCheckpoint(repo.dir, "chat-flags", "turn-sparse", "pre")).tree,
    await expectedReadTreeBaselineOid(repo.dir),
  );
  await git(repo.dir, ["sparse-checkout", "disable"]);
});

test("captureTurnCheckpoint handles conflicted/unmerged index, unborn HEAD, linked worktrees, and symlinked/corrupt indexes safely", async (t) => {
  // 1. Conflicted/unmerged index fallback
  const conflictRepo = await initTempRepo();
  t.after(() => conflictRepo.cleanup());
  await git(conflictRepo.dir, ["checkout", "-b", "branch-a"]);
  await fs.writeFile(path.join(conflictRepo.dir, "README.md"), "branch-a version\n", "utf8");
  await git(conflictRepo.dir, ["commit", "-am", "branch-a"]);
  await git(conflictRepo.dir, ["checkout", "main"]);
  await fs.writeFile(path.join(conflictRepo.dir, "README.md"), "main version\n", "utf8");
  await git(conflictRepo.dir, ["commit", "-am", "main"]);
  await assert.rejects(() => git(conflictRepo.dir, ["merge", "branch-a"]));

  const conflictIndexBefore = await fs.readFile(path.join(conflictRepo.dir, ".git", "index"));
  const conflictCapture = await gitCaptureTurnCheckpoint(
    conflictRepo.dir,
    "chat-conflict",
    "turn-1",
    "pre",
  );
  assert.equal(conflictCapture.tree, await expectedReadTreeBaselineOid(conflictRepo.dir));
  assert.deepEqual(
    await fs.readFile(path.join(conflictRepo.dir, ".git", "index")),
    conflictIndexBefore,
  );

  // 2. Unborn HEAD repo fallback
  const unbornDir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-turn-ckpt-unborn-"));
  t.after(() => fs.rm(unbornDir, { recursive: true, force: true }));
  await git(unbornDir, ["init", "-b", "main"]);
  await fs.writeFile(path.join(unbornDir, "first.txt"), "unborn file\n", "utf8");
  const unbornCapture = await gitCaptureTurnCheckpoint(unbornDir, "chat-unborn", "turn-1", "pre");
  assert.equal(unbornCapture.usedCleanHeadFastPath, false);
  assert.equal(unbornCapture.head, undefined);
  assert.equal(unbornCapture.tree, await expectedReadTreeBaselineOid(unbornDir));

  // 3. Linked worktree resolves its own per-worktree index without touching main index
  const wtBase = await initTempRepo();
  t.after(() => wtBase.cleanup());
  const wtParent = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-turn-ckpt-wt-"));
  t.after(() => fs.rm(wtParent, { recursive: true, force: true }));
  const linkedPath = path.join(wtParent, "linked");
  await git(wtBase.dir, ["worktree", "add", "-b", "wt-branch", linkedPath]);
  await fs.writeFile(path.join(linkedPath, "README.md"), "# Linked worktree edit\n", "utf8");
  await fs.writeFile(path.join(linkedPath, "wt-new.txt"), "linked new\n", "utf8");
  const mainIndexBefore = await fs.readFile(path.join(wtBase.dir, ".git", "index"));
  const linkedIndexPath = path.resolve(
    linkedPath,
    await git(linkedPath, ["rev-parse", "--git-path", "index"]),
  );
  const linkedIndexBefore = await fs.readFile(linkedIndexPath);
  const wtCapture = await gitCaptureTurnCheckpoint(linkedPath, "chat-wt", "turn-1", "pre");
  assert.equal(wtCapture.tree, await expectedReadTreeBaselineOid(linkedPath));
  assert.deepEqual(await fs.readFile(path.join(wtBase.dir, ".git", "index")), mainIndexBefore);
  assert.deepEqual(await fs.readFile(linkedIndexPath), linkedIndexBefore);

  // 4. Symlinked .git/index safety (refuses symlink and falls back cleanly)
  const symRepo = await initTempRepo();
  t.after(() => symRepo.cleanup());
  await fs.writeFile(path.join(symRepo.dir, "README.md"), "# Symlink index test\n", "utf8");
  const realIdx = path.join(symRepo.dir, ".git", "index");
  const movedIdx = path.join(symRepo.dir, ".git", "index-target");
  await fs.rename(realIdx, movedIdx);
  await fs.symlink(movedIdx, realIdx);
  const targetBefore = await fs.readFile(movedIdx);
  const symCapture = await gitCaptureTurnCheckpoint(symRepo.dir, "chat-sym", "turn-1", "pre");
  assert.equal(symCapture.tree, await expectedReadTreeBaselineOid(symRepo.dir));
  assert.deepEqual(await fs.readFile(movedIdx), targetBefore);
  assert.equal((await fs.lstat(realIdx)).isSymbolicLink(), true);

  // 5. Corrupt .git/index falls back cleanly in captureWorktreeTreeOid
  const corruptRepo = await initTempRepo();
  t.after(() => corruptRepo.cleanup());
  await fs.writeFile(path.join(corruptRepo.dir, "README.md"), "# Corrupt index fallback\n", "utf8");
  await fs.writeFile(path.join(corruptRepo.dir, ".git", "index"), "NOT_A_VALID_GIT_INDEX", "utf8");
  const corruptSnapshot = await gitCaptureManagedWorktreeSnapshot(
    corruptRepo.dir,
    corruptRepo.dir,
    randomUUID(),
  );
  assert.equal(corruptSnapshot.tree, await expectedReadTreeBaselineOid(corruptRepo.dir));
});

test("captureTurnCheckpoint preserves exact tree OID and real index on a 5,000-file repository", async (t) => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-turn-ckpt-5k-"));
  t.after(() => fs.rm(dir, { recursive: true, force: true }));
  await git(dir, ["init", "-b", "main"]);

  const fileCount = 5_000;
  const dirCount = Math.ceil(fileCount / 250);
  for (let d = 0; d < dirCount; d += 1) {
    await fs.mkdir(path.join(dir, `pkg-${String(d).padStart(2, "0")}`), { recursive: true });
  }
  const batch = 250;
  for (let start = 0; start < fileCount; start += batch) {
    const end = Math.min(fileCount, start + batch);
    await Promise.all(
      Array.from({ length: end - start }, (_, offset) => {
        const i = start + offset;
        const folder = `pkg-${String(Math.floor(i / 250)).padStart(2, "0")}`;
        return fs.writeFile(
          path.join(dir, folder, `f-${String(i).padStart(4, "0")}.ts`),
          `export const id = ${i};\n`,
          "utf8",
        );
      }),
    );
  }
  await git(dir, ["add", "-A"]);
  await git(dir, ["commit", "-m", "Seed 5k files"]);
  await git(dir, ["status", "--porcelain"]);

  // Dirty one file and add one untracked file
  await fs.writeFile(path.join(dir, "pkg-00", "f-0000.ts"), "export const id = -1;\n", "utf8");
  await fs.writeFile(path.join(dir, "added.ts"), "export const added = true;\n", "utf8");

  const indexBefore = await fs.readFile(path.join(dir, ".git", "index"));
  const expected = await expectedReadTreeBaselineOid(dir);
  const captured = await gitCaptureTurnCheckpoint(dir, "chat-5k", "turn-1", "pre");
  assert.equal(captured.usedCleanHeadFastPath, false);
  assert.equal(captured.tree, expected);
  assert.deepEqual(await fs.readFile(path.join(dir, ".git", "index")), indexBefore);
});
