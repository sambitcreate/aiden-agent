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
  listChatTurnCheckpoints,
  pruneDeletedChatCheckpoints,
  queryTurnCheckpointDiff,
  rollbackChatTurnCheckpoint,
} from "./git-turn-checkpoints.js";
import { createChatImageStore } from "./chat-image-store.js";
import { createChatStore } from "./chat-store-core.js";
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

test("turn checkpoint list, diff, and rollback work on image-bearing chats without hydrating stored images from disk", async (t) => {
  const repo = await initTempRepo();
  const chatsDir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-turn-ckpt-store-"));
  t.after(async () => {
    await repo.cleanup();
    await fs.rm(chatsDir, { recursive: true, force: true });
  });

  const baseImages = createChatImageStore(async () => chatsDir);
  let imageReads = 0;
  const countingImages: typeof baseImages = {
    ...baseImages,
    async read(sha256, size) {
      imageReads += 1;
      return baseImages.read(sha256, size);
    },
  };
  const store = createChatStore(async () => chatsDir, undefined, { images: countingImages });
  const chat = await store.create({ title: "Image Heavy Checkpoint Chat", workspaceId: "ws-img" });

  // Persist multiple distinct PNG screenshots so chatStore.get() would hydrate them from disk.
  for (let i = 0; i < 4; i += 1) {
    const raw = Buffer.alloc(1024, i + 1);
    raw.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], 0);
    await store.appendMessage(chat.id, {
      role: "user",
      content: `Screenshot ${i}`,
      attachments: [
        {
          id: `img-${i}`,
          name: `shot-${i}.png`,
          kind: "image",
          mimeType: "image/png",
          size: raw.byteLength,
          data: raw.toString("base64"),
        },
      ],
    });
  }

  const pre = await capturePreTurnCheckpoint(repo.dir, chat.id, "turn-img-1");
  await fs.writeFile(
    path.join(repo.dir, "README.md"),
    "# Demo\nupdated with screenshots\n",
    "utf8",
  );
  const summary = await capturePostTurnCheckpointAndPrune(repo.dir, chat.id, "turn-img-1", pre);
  assert.ok(summary);
  await store.appendMessage(chat.id, {
    role: "assistant",
    content: "Updated README",
    turnCheckpoint: summary,
  });

  // Control: chatStore.get() hydrates every stored image from disk.
  imageReads = 0;
  const hydrated = await store.get(chat.id);
  assert.ok(hydrated);
  assert.equal(imageReads, 4);

  // Hot-path checkpoint operations must succeed identically with zero image reads.
  imageReads = 0;
  const listed = await listChatTurnCheckpoints(repo.dir, chat.id, store, "ws-img");
  assert.equal(listed.isRepo, true);
  assert.equal(listed.checkpoints.length, 1);
  assert.equal(listed.checkpoints[0]?.checkpoint.turnId, "turn-img-1");
  assert.equal(imageReads, 0, "listChatTurnCheckpoints must not hydrate stored images");

  const diff = await queryTurnCheckpointDiff(
    repo.dir,
    { chatId: chat.id, turnId: "turn-img-1" },
    store,
    undefined,
    "ws-img",
  );
  assert.match(diff.patch, /updated with screenshots/u);
  assert.equal(imageReads, 0, "queryTurnCheckpointDiff must not hydrate stored images");

  const head = await git(repo.dir, ["rev-parse", "HEAD"]);
  const workspace: Workspace = {
    id: "ws-img",
    name: "Image Workspace",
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
  const rolledBack = await rollbackChatTurnCheckpoint(
    repo.dir,
    workspace,
    { chatId: chat.id, turnId: "turn-img-1" },
    {
      chatStore: store,
      safety: {
        isChatBusy: () => false,
        listWorkspaces: async () => [workspace],
        listChats: async () => [],
        readChat: async () => null,
        listActiveSubagentRuns: async () => [],
      },
    },
  );
  assert.equal(rolledBack.ok, true);
  assert.equal(imageReads, 0, "rollbackChatTurnCheckpoint must not hydrate stored images");
  assert.equal(
    await fs.readFile(path.join(repo.dir, "README.md"), "utf8"),
    "# Demo\ninitial line\n",
  );
});
