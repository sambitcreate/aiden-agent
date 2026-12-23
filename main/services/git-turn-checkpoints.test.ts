import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { promisify } from "node:util";
import test from "node:test";
import {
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
  pruneDeletedChatCheckpoints,
} from "./git-turn-checkpoints.js";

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
