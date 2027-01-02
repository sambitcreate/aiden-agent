import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs/promises";
import fsPromises from "node:fs/promises";
import { syncBuiltinESMExports } from "node:module";
import * as path from "node:path";
import test from "node:test";
import { captureAnalyticsEvents } from "./analytics/test-support.js";
import { promisify } from "node:util";
import {
  createGitWorkspaceSummaryReader,
  GitManagedWorktreeDeleteError,
  GitService,
  GitServiceError,
  parseGitNameStatus,
  parseGitNumstat,
  parseGitReviewStatus,
  parseGitStatus,
  parseRemoteRefs,
} from "./git.js";
import { removeManagedWorkspace } from "./managed-worktree-removal-core.js";
import {
  ManagedWorktreeRemoverError,
  removeManagedWorktreeDirectory,
} from "./managed-worktree-remover.js";
import { reconcilePendingManagedWorktreeDeletions } from "./managed-worktree-deletion-recovery.js";
import type { Workspace } from "./types.js";
import { withWorkspaceScheduleRestoration } from "./workspace-schedule-restoration.js";
import { createGitRepository, git, temporaryGitDirectory } from "./git-test-support.js";

const execFileAsync = promisify(execFile);

const temporaryDirectory = (t: test.TestContext): Promise<string> =>
  temporaryGitDirectory(t, "aiden-git-test-");

async function waitForFile(filePath: string, timeoutMs = 5_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      await fs.access(filePath);
      return;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  throw new Error(`Timed out waiting for ${path.basename(filePath)}.`);
}

const createRepository = (t: test.TestContext): Promise<string> =>
  createGitRepository(t, "aiden-git-test-");

test("a workspace summary names the repository root, and only a clean answer says a folder is not a repository", async (t) => {
  const service = new GitService({ cacheTtlMs: 0 });
  const repository = await createRepository(t);
  const canonicalRepository = await fs.realpath(repository);
  const subfolder = path.join(repository, "packages", "web");
  await fs.mkdir(subfolder, { recursive: true });
  await fs.writeFile(path.join(repository, "NOTES.md"), "draft\n", "utf8");

  const top = await service.workspaceSummary(repository);
  const nested = await service.workspaceSummary(subfolder);
  assert.equal(top.root, canonicalRepository);
  assert.equal(nested.root, canonicalRepository, "folders in one repository share its root");
  assert.equal(nested.info.isRepo, true);
  assert.equal(nested.info.branch, "main");
  assert.equal(nested.info.uncommitted, 1);

  const plain = await temporaryDirectory(t);
  assert.deepEqual(await service.workspaceSummary(plain), {
    root: await fs.realpath(plain),
    info: { isRepo: false },
  });

  await assert.rejects(
    service.workspaceSummary(path.join(plain, "missing")),
    "a missing folder is a failure, not a non-repository",
  );

  const corrupt = path.join(await temporaryDirectory(t), "corrupt");
  await fs.mkdir(corrupt);
  await fs.writeFile(
    path.join(corrupt, ".git"),
    "gitdir: /nonexistent/aiden-corrupt-repository\n",
    "utf8",
  );
  await assert.rejects(
    service.workspaceSummary(corrupt),
    "a broken repository is a failure, not a non-repository",
  );

  await git(repository, ["checkout", "--detach"]);
  const detached = await service.workspaceSummary(repository);
  assert.equal(detached.info.isRepo, true);
  assert.equal(detached.info.detached, true);
});

test("non-Git folders cache negative discovery with marker pre-checks and avoid repeat Git spawns", async (t) => {
  const scratch = await temporaryDirectory(t);
  const logFile = path.join(scratch, "git-calls.ndjson");
  const wrapper = path.join(scratch, "git-counting.mjs");
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { appendFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      "const args = process.argv.slice(2);",
      `appendFileSync(${JSON.stringify(logFile)}, JSON.stringify(args) + '\\n');`,
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );

  const readCalls = async (): Promise<string[][]> => {
    try {
      const content = await fs.readFile(logFile, "utf8");
      return content
        .split("\n")
        .filter(Boolean)
        .map((line) => JSON.parse(line) as string[]);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
  };
  const resetCalls = async (): Promise<void> => {
    await fs.rm(logFile, { force: true });
  };

  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });

  // 1. Plain folder spawns at most 1 rev-parse on first read and 0 on repeat reads.
  const plainParent = path.join(scratch, "plain-parent");
  const plainChild = path.join(plainParent, "child");
  await fs.mkdir(plainChild, { recursive: true });
  const canonicalChild = await fs.realpath(plainChild);

  const first = await service.workspaceSummary(plainChild);
  assert.deepEqual(first, { root: canonicalChild, info: { isRepo: false } });
  const firstCalls = await readCalls();
  assert.equal(firstCalls.length, 1, "first read of a plain folder spawns at most one Git probe");
  assert.equal(firstCalls[0][0], "rev-parse");

  await resetCalls();
  assert.deepEqual(await service.workspaceSummary(plainChild), {
    root: canonicalChild,
    info: { isRepo: false },
  });
  assert.deepEqual(await service.info(plainChild), { isRepo: false });
  assert.deepEqual(await service.branches(plainChild), {
    isRepo: false,
    branches: [],
    remoteBranches: [],
    uncommitted: 0,
  });
  assert.deepEqual(
    await readCalls(),
    [],
    "repeat reads of an unchanged plain folder spawn zero Git processes",
  );

  // 2. invalidateWorktreeDisplayCache clears the negative cache.
  await service.invalidateWorktreeDisplayCache(plainChild);
  await resetCalls();
  assert.deepEqual(await service.workspaceSummary(plainChild), {
    root: canonicalChild,
    info: { isRepo: false },
  });
  assert.equal((await readCalls()).length, 1, "invalidated folder re-probes once");
  await resetCalls();
  assert.deepEqual(await service.workspaceSummary(plainChild), {
    root: canonicalChild,
    info: { isRepo: false },
  });
  assert.deepEqual(await readCalls(), [], "re-cached folder skips Git again");

  // 3. A new parent HEAD file invalidates the fast path and forces Git to re-probe.
  await fs.writeFile(path.join(plainParent, "HEAD"), "ref: refs/heads/main\n", "utf8");
  await resetCalls();
  const withParentHead = await service.workspaceSummary(plainChild);
  assert.deepEqual(withParentHead, { root: canonicalChild, info: { isRepo: false } });
  assert.ok(
    (await readCalls()).length > 0,
    "a new parent HEAD file bypasses the negative cache and probes Git",
  );
  await fs.rm(path.join(plainParent, "HEAD"));

  // Re-cache plainChild after removing HEAD, then turn plainParent into a real repository via git init.
  await service.workspaceSummary(plainChild);
  await resetCalls();
  assert.deepEqual(await service.workspaceSummary(plainChild), {
    root: canonicalChild,
    info: { isRepo: false },
  });
  assert.deepEqual(await readCalls(), []);

  await git(plainParent, ["init", "-b", "main"]);
  const afterInit = await service.workspaceSummary(plainChild);
  assert.equal(afterInit.root, await fs.realpath(plainParent));
  assert.equal(afterInit.info.isRepo, true);

  // 4. Deleting a previously cached plain folder is still detected.
  const disposable = path.join(scratch, "disposable");
  await fs.mkdir(disposable);
  assert.deepEqual(await service.workspaceSummary(disposable), {
    root: await fs.realpath(disposable),
    info: { isRepo: false },
  });
  await fs.rm(disposable, { recursive: true, force: true });
  await assert.rejects(
    service.workspaceSummary(disposable),
    "a deleted cached plain folder rejects workspaceSummary",
  );

  // 5. A corrupt .git pointer written into a previously cached plain folder fails closed.
  const corrupted = path.join(scratch, "corrupted");
  await fs.mkdir(corrupted);
  assert.deepEqual(await service.workspaceSummary(corrupted), {
    root: await fs.realpath(corrupted),
    info: { isRepo: false },
  });
  await fs.writeFile(
    path.join(corrupted, ".git"),
    "gitdir: /nonexistent/aiden-corrupt-repository\n",
    "utf8",
  );
  await assert.rejects(
    service.workspaceSummary(corrupted),
    (error) => error instanceof GitServiceError && error.code === "command_failed",
    "a corrupt .git pointer in a previously cached folder throws command_failed",
  );
  // A second read of the corrupt folder must still throw (never cached as non-repo).
  await assert.rejects(
    service.workspaceSummary(corrupted),
    (error) => error instanceof GitServiceError && error.code === "command_failed",
    "a corrupt .git pointer is never cached as a non-repository",
  );
});

test("the workspace summary reader lets a slow git status finish that an ordinary read gives up on", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const started = path.join(root, "status-started");
  const release = path.join(root, "status-release");
  const wrapper = path.join(root, "git-slow-status.mjs");
  // `git status` waits, in real time, until the test releases it; everything else is real Git.
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { existsSync, writeFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      "const args = process.argv.slice(2);",
      "const run = () => {",
      "  const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "  if (result.error) throw result.error;",
      "  process.exit(result.status ?? 1);",
      "};",
      "if (args[0] === 'status') {",
      `  writeFileSync(${JSON.stringify(started)}, 'started\\n');`,
      `  const poll = setInterval(() => { if (existsSync(${JSON.stringify(release)})) { clearInterval(poll); run(); } }, 10);`,
      "} else run();",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  const waitForStatus = async () => {
    const deadline = Date.now() + 10_000;
    while (Date.now() < deadline) {
      try {
        await fs.access(started);
        await fs.rm(started);
        return;
      } catch {
        await new Promise((resolve) => setImmediate(resolve));
      }
    }
    throw new Error("git status never started");
  };

  // Git's time limits run on the mocked clock, so ten seconds pass at once.
  t.mock.timers.enable({ apis: ["setTimeout"] });

  const ordinary = new GitService({ cacheTtlMs: 0, gitBinary: wrapper }).info(repository);
  await waitForStatus();
  t.mock.timers.tick(10_000);
  await assert.rejects(
    ordinary,
    (error) => error instanceof GitServiceError && error.code === "timeout",
    "an ordinary read keeps its short limit",
  );

  const summary = createGitWorkspaceSummaryReader({ gitBinary: wrapper })(repository);
  await waitForStatus();
  t.mock.timers.tick(10_000);
  await fs.writeFile(release, "go\n", "utf8");
  const read = await summary;
  assert.equal(read.root, await fs.realpath(repository));
  assert.equal(read.info.isRepo, true);
  assert.equal(read.info.branch, "main");
});

test("unpushed commits count what no remote holds, and an unreadable branch is never zero", async (t) => {
  const repository = await createRepository(t);
  const service = new GitService({ cacheTtlMs: 0 });
  await git(repository, ["branch", "work"]);
  assert.equal(
    await service.managedWorktreeUnpushedCommits(repository, "work"),
    1,
    "no remote holds it",
  );

  await git(repository, ["update-ref", "refs/remotes/origin/main", "HEAD"]);
  assert.equal(await service.managedWorktreeUnpushedCommits(repository, "work"), 0);

  // Branch with an explicit upstream counts commits ahead of that upstream directly.
  await git(repository, ["remote", "add", "origin", "https://example.com/repo.git"]);
  await git(repository, ["branch", "--set-upstream-to=origin/main", "work"]);
  assert.equal(await service.managedWorktreeUnpushedCommits(repository, "work"), 0);
  await git(repository, ["checkout", "work"]);
  await fs.writeFile(path.join(repository, "LOCAL.md"), "ahead\n", "utf8");
  await git(repository, ["add", "LOCAL.md"]);
  await git(repository, ["commit", "-m", "local commit"]);
  assert.equal(await service.managedWorktreeUnpushedCommits(repository, "work"), 1);

  // "Zero unpushed" lets a worktree be deleted, so a failed read must not say so.
  await assert.rejects(service.managedWorktreeUnpushedCommits(repository, "no-such-branch"));
});

test("managedWorktreeStates batches worktrees per repository, matches single-worktree counts, and fails closed on missing branches", async (t) => {
  const repository = await createRepository(t);
  const worktreesDir = await temporaryDirectory(t);
  await git(repository, ["remote", "add", "origin", "https://example.com/repo.git"]);
  await git(repository, ["update-ref", "refs/remotes/origin/main", "HEAD"]);

  // 1) Clean worktree pushed to origin/main
  const cleanPath = path.join(worktreesDir, "wt-clean");
  await git(repository, ["worktree", "add", "-b", "feat-clean", cleanPath, "HEAD"]);

  // 2) Dirty worktree (modified + untracked) pushed to origin/main
  const dirtyPath = path.join(worktreesDir, "wt-dirty");
  await git(repository, ["worktree", "add", "-b", "feat-dirty", dirtyPath, "HEAD"]);
  await fs.writeFile(path.join(dirtyPath, "UNTRACKED.txt"), "hello\n", "utf8");

  // 3) Unpushed worktree with explicit upstream tracking origin/main
  const unpushedUpstreamPath = path.join(worktreesDir, "wt-unpushed-up");
  await git(repository, [
    "worktree",
    "add",
    "-b",
    "feat-unpushed-up",
    unpushedUpstreamPath,
    "HEAD",
  ]);
  await git(unpushedUpstreamPath, ["branch", "--set-upstream-to=origin/main", "feat-unpushed-up"]);
  await fs.writeFile(path.join(unpushedUpstreamPath, "UP.txt"), "1\n", "utf8");
  await git(unpushedUpstreamPath, ["add", "UP.txt"]);
  await git(unpushedUpstreamPath, ["commit", "-m", "ahead of upstream"]);

  // 4) Unpushed worktree without upstream (2 commits ahead of all remotes)
  const unpushedNoUpPath = path.join(worktreesDir, "wt-unpushed-noup");
  await git(repository, ["worktree", "add", "-b", "feat-unpushed-noup", unpushedNoUpPath, "HEAD"]);
  await fs.writeFile(path.join(unpushedNoUpPath, "A.txt"), "1\n", "utf8");
  await git(unpushedNoUpPath, ["add", "A.txt"]);
  await git(unpushedNoUpPath, ["commit", "-m", "local 1"]);
  await fs.writeFile(path.join(unpushedNoUpPath, "B.txt"), "2\n", "utf8");
  await git(unpushedNoUpPath, ["add", "B.txt"]);
  await git(unpushedNoUpPath, ["commit", "-m", "local 2"]);

  // Count git subprocess invocations via a thin wrapper to verify repository batching.
  const spawnLog = path.join(worktreesDir, "git-spawns.log");
  const wrapper = path.join(worktreesDir, "git-count-wrapper.mjs");
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { appendFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `appendFileSync(${JSON.stringify(spawnLog)}, process.argv.slice(2).join(' ') + '\\n');`,
      "const result = spawnSync('git', process.argv.slice(2), { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "process.exit(result.status ?? 1);",
    ].join("\n"),
    { mode: 0o755 },
  );

  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });
  const targets = [
    { repositoryPath: repository, worktreePath: cleanPath, branch: "feat-clean" },
    { repositoryPath: repository, worktreePath: dirtyPath, branch: "feat-dirty" },
    {
      repositoryPath: repository,
      worktreePath: unpushedUpstreamPath,
      branch: "feat-unpushed-up",
    },
    { repositoryPath: repository, worktreePath: unpushedNoUpPath, branch: "feat-unpushed-noup" },
    { repositoryPath: repository, worktreePath: cleanPath, branch: "no-such-branch" },
  ];

  const batched = await service.managedWorktreeStates(targets);
  assert.deepEqual(batched[0], { uncommitted: 0, unpushed: 0 });
  assert.deepEqual(batched[1], { uncommitted: 1, unpushed: 0 });
  assert.deepEqual(batched[2], { uncommitted: 0, unpushed: 1 });
  assert.deepEqual(batched[3], { uncommitted: 0, unpushed: 2 });
  assert.equal(batched[4], null, "missing branch fails closed so gitStateKnown becomes false");

  // Confirm exact parity with single-worktree methods for valid targets.
  const plainService = new GitService({ cacheTtlMs: 0 });
  for (let index = 0; index < 4; index += 1) {
    const target = targets[index]!;
    const [dirty, unpushed] = await Promise.all([
      plainService.managedWorktreeDirtyState(target.repositoryPath, target.worktreePath),
      plainService.managedWorktreeUnpushedCommits(target.repositoryPath, target.branch),
    ]);
    assert.deepEqual(batched[index], { uncommitted: dirty.uncommitted, unpushed });
  }

  // Verify shared repo discovery + for-each-ref ran once for the whole group.
  const spawns = (await fs.readFile(spawnLog, "utf8")).trim().split("\n").filter(Boolean);
  const revParseSpawns = spawns.filter((line) => line.startsWith("rev-parse "));
  const forEachRefSpawns = spawns.filter((line) => line.startsWith("for-each-ref "));
  assert.equal(revParseSpawns.length, 1, "repository discovery runs once per repositoryPath");
  assert.equal(forEachRefSpawns.length, 1, "for-each-ref runs once per repositoryPath");
  assert.ok(spawns.length <= 10, `expected <= 10 git spawns for 5 targets, saw ${spawns.length}`);

  // Aborted signal spawns zero processes and returns all null.
  const beforeAbortCount = spawns.length;
  const aborted = new AbortController();
  aborted.abort();
  const skipped = await service.managedWorktreeStates(targets, { signal: aborted.signal });
  assert.deepEqual(skipped, [null, null, null, null, null]);
  const afterAbortSpawns = (await fs.readFile(spawnLog, "utf8")).trim().split("\n").filter(Boolean);
  assert.equal(
    afterAbortSpawns.length,
    beforeAbortCount,
    "aborted batch spawns zero git processes",
  );
});

test("managedWorktreeStates isolates an interior worktree probe failure without dropping neighbours", async (t) => {
  const repository = await createRepository(t);
  const worktreesDir = await temporaryDirectory(t);
  await git(repository, ["remote", "add", "origin", "https://example.com/repo.git"]);
  await git(repository, ["update-ref", "refs/remotes/origin/main", "HEAD"]);
  const firstPath = path.join(worktreesDir, "wt-first");
  const thirdPath = path.join(worktreesDir, "wt-third");
  await git(repository, ["worktree", "add", "-b", "feat-first", firstPath, "HEAD"]);
  await git(repository, ["worktree", "add", "-b", "feat-third", thirdPath, "HEAD"]);
  await fs.writeFile(path.join(thirdPath, "DIRTY.txt"), "dirty\n", "utf8");

  const service = new GitService({ cacheTtlMs: 0 });
  const batched = await service.managedWorktreeStates([
    { repositoryPath: repository, worktreePath: firstPath, branch: "feat-first" },
    {
      repositoryPath: repository,
      worktreePath: path.join(worktreesDir, "wt-missing"),
      branch: "feat-first",
    },
    { repositoryPath: repository, worktreePath: thirdPath, branch: "feat-third" },
  ]);
  assert.deepEqual(batched[0], { uncommitted: 0, unpushed: 0 });
  assert.equal(batched[1], null, "the interior probe failure fails closed");
  assert.deepEqual(batched[2], { uncommitted: 1, unpushed: 0 });
});

test("managedWorktreeStates falls back to per-worktree probes when a repository ref listing overflows", async (t) => {
  const repository = await createRepository(t);
  const worktreesDir = await temporaryDirectory(t);
  await git(repository, ["remote", "add", "origin", "https://example.com/repo.git"]);
  await git(repository, ["update-ref", "refs/remotes/origin/main", "HEAD"]);
  const cleanPath = path.join(worktreesDir, "wt-clean");
  const dirtyPath = path.join(worktreesDir, "wt-dirty");
  await git(repository, ["worktree", "add", "-b", "feat-clean", cleanPath, "HEAD"]);
  await git(repository, ["worktree", "add", "-b", "feat-dirty", dirtyPath, "HEAD"]);
  await fs.writeFile(path.join(dirtyPath, "DIRTY.txt"), "dirty\n", "utf8");
  for (let index = 0; index < 12; index += 1) {
    await git(repository, ["branch", `extra-${String(index).padStart(2, "0")}`]);
  }
  for (let index = 0; index < 6; index += 1) {
    await git(repository, ["update-ref", `refs/remotes/origin/old-${index}`, "HEAD"]);
  }

  const spawnLog = path.join(worktreesDir, "git-fallback-spawns.log");
  const wrapper = path.join(worktreesDir, "git-fallback-wrapper.mjs");
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { appendFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `appendFileSync(${JSON.stringify(spawnLog)}, process.argv.slice(2).join(' ') + '\\n');`,
      "const result = spawnSync('git', process.argv.slice(2), { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "process.exit(result.status ?? 1);",
    ].join("\n"),
    { mode: 0o755 },
  );

  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper, maxBufferBytes: 800 });
  const batched = await service.managedWorktreeStates([
    { repositoryPath: repository, worktreePath: cleanPath, branch: "feat-clean" },
    { repositoryPath: repository, worktreePath: dirtyPath, branch: "feat-dirty" },
  ]);
  assert.deepEqual(batched[0], { uncommitted: 0, unpushed: 0 });
  assert.deepEqual(batched[1], { uncommitted: 1, unpushed: 0 });
  const spawns = (await fs.readFile(spawnLog, "utf8")).trim().split("\n").filter(Boolean);
  assert.ok(
    spawns.some((line) => line.startsWith("for-each-ref --format=%(refname) refs/remotes")),
    "an over-cap repository listing falls back to per-worktree probes",
  );
});

async function persistRemovalJournal(
  created: Awaited<ReturnType<GitService["createWorktree"]>>,
  phase:
    | "prepared"
    | "quarantined"
    | "checkout_cleanup_started"
    | "checkout_complete"
    | "admin_cleanup_started"
    | "needs_review"
    | "filesystem_complete" = "prepared",
  manifestDigests: {
    admin?: string;
    checkout?: string;
  } = {},
): Promise<string> {
  const checkoutQuarantine = path.join(
    path.dirname(created.path),
    `.aiden-removing-${created.ownershipToken}`,
  );
  const gitDirQuarantine = path.join(
    path.dirname(created.worktreeGitDir),
    `.aiden-removing-${created.ownershipToken}`,
  );
  const checkoutAuthorization = path.join(
    path.dirname(created.path),
    `.aiden-authorizing-${created.ownershipToken}`,
  );
  const gitDirAuthorization = path.join(
    path.dirname(created.worktreeGitDir),
    `.aiden-authorizing-${created.ownershipToken}`,
  );
  const journalPath = `${checkoutQuarantine}.json`;
  const admin = await fs.lstat(created.worktreeGitDir);
  const adminGitdirContents = await fs.readFile(
    path.join(created.worktreeGitDir, "gitdir"),
    "utf8",
  );
  await fs.writeFile(
    journalPath,
    `${JSON.stringify({
      version: 3,
      phase,
      adminDevice: admin.dev,
      adminGitdirContents,
      adminInode: admin.ino,
      adminManifestDigest: manifestDigests.admin ?? null,
      branch: created.branch,
      checkoutDevice: created.worktreeDevice,
      checkoutInode: created.worktreeInode,
      checkoutManifestDigest: manifestDigests.checkout ?? null,
      checkoutPath: created.path,
      checkoutAuthorization,
      checkoutQuarantine,
      createdFromHead: created.createdFromHead,
      gitDir: created.worktreeGitDir,
      gitDirAuthorization,
      gitDirQuarantine,
      ownershipToken: created.ownershipToken,
      repositoryPath: created.repositoryPath,
    })}\n`,
    { encoding: "utf8", mode: 0o600 },
  );
  return journalPath;
}

async function prepareMissingRemovalRoot(
  t: test.TestContext,
  target: "admin" | "checkout",
  manifestDigest: string | null,
  branchSuffix: string,
): Promise<{
  created: Awaited<ReturnType<GitService["createWorktree"]>>;
  journalPath: string;
  manifestPath: string;
  repository: string;
  targetPath: string;
}> {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const creator = new GitService({ cacheTtlMs: 0 });
  const created = await creator.createWorktree(repository, root, `codex/${target}-${branchSuffix}`);
  const checkoutQuarantine = path.join(
    path.dirname(created.path),
    `.aiden-removing-${created.ownershipToken}`,
  );
  const adminQuarantine = path.join(
    path.dirname(created.worktreeGitDir),
    `.aiden-removing-${created.ownershipToken}`,
  );
  const journalPath = await persistRemovalJournal(
    created,
    target === "checkout" ? "checkout_cleanup_started" : "admin_cleanup_started",
    {
      ...(target === "checkout" && manifestDigest !== null ? { checkout: manifestDigest } : {}),
      ...(target === "admin" && manifestDigest !== null ? { admin: manifestDigest } : {}),
    },
  );
  await fs.rename(created.path, checkoutQuarantine);
  await fs.rename(created.worktreeGitDir, adminQuarantine);
  await fs.rm(checkoutQuarantine, { recursive: true });
  if (target === "admin") {
    await fs.rm(adminQuarantine, { recursive: true });
  }
  const targetPath = target === "checkout" ? checkoutQuarantine : adminQuarantine;
  return {
    created,
    journalPath,
    manifestPath: path.join(
      path.dirname(targetPath),
      `.aiden-removal-manifest-${created.ownershipToken}`,
    ),
    repository,
    targetPath,
  };
}

async function commitWithParent(
  repository: string,
  parent: string,
  message: string,
): Promise<string> {
  const tree = await git(repository, ["rev-parse", `${parent}^{tree}`]);
  return git(repository, ["commit-tree", tree, "-p", parent, "-m", message]);
}

async function writeRefAdvanceWrapper(
  directory: string,
  input: {
    advancedHead: string;
    expectedHead: string;
    refName: string;
    stallWorktreeAdd?: boolean;
  },
): Promise<string> {
  const wrapper = path.join(directory, `git-ref-race-${Date.now().toString(36)}.mjs`);
  const source = `#!/usr/bin/env node
import { spawnSync } from "node:child_process";

const realGit = "/usr/bin/git";
const args = process.argv.slice(2);
const run = (nextArgs) => spawnSync(realGit, nextArgs, {
  cwd: process.cwd(),
  encoding: "utf8",
  env: process.env,
});
const forward = (result) => {
  if (result.stdout) process.stdout.write(result.stdout);
  if (result.stderr) process.stderr.write(result.stderr);
  if (result.error) {
    process.stderr.write(String(result.error));
    process.exit(1);
  }
};

if (
  args[0] === "update-ref" &&
  args[1] === "-d" &&
  args[2] === ${JSON.stringify(input.refName)} &&
  args[3] === ${JSON.stringify(input.expectedHead)}
) {
  const advanced = run([
    "update-ref",
    ${JSON.stringify(input.refName)},
    ${JSON.stringify(input.advancedHead)},
    ${JSON.stringify(input.expectedHead)},
  ]);
  forward(advanced);
  if (advanced.status !== 0) process.exit(advanced.status ?? 1);
}

const result = run(args);
forward(result);
if (
  ${JSON.stringify(input.stallWorktreeAdd === true)} &&
  args[0] === "worktree" &&
  args[1] === "add" &&
  result.status === 0
) {
  await new Promise((resolve) => setTimeout(resolve, 30_000));
}
process.exit(result.status ?? 1);
`;
  await fs.writeFile(wrapper, source, { encoding: "utf8", mode: 0o700 });
  return wrapper;
}

async function writeUnregisteredTargetWrapper(
  directory: string,
  targetRecord: string,
): Promise<string> {
  const wrapper = path.join(directory, `git-unregistered-target-${Date.now().toString(36)}.mjs`);
  const source = `#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const args = process.argv.slice(2);
if (args[0] === "worktree" && args[1] === "add") {
  const separator = args.indexOf("--");
  const target = separator >= 0 ? args[separator + 1] : undefined;
  if (!target) process.exit(2);
  mkdirSync(target, { recursive: true });
  writeFileSync(join(target, "external-sentinel.txt"), "external directory must survive\\n");
  writeFileSync(${JSON.stringify(targetRecord)}, target);
  process.stderr.write("simulated failure before Git registration\\n");
  process.exit(128);
}

const result = spawnSync("/usr/bin/git", args, {
  cwd: process.cwd(),
  encoding: "utf8",
  env: process.env,
});
if (result.stdout) process.stdout.write(result.stdout);
if (result.stderr) process.stderr.write(result.stderr);
if (result.error) {
  process.stderr.write(String(result.error));
  process.exit(1);
}
process.exit(result.status ?? 1);
`;
  await fs.writeFile(wrapper, source, { encoding: "utf8", mode: 0o700 });
  return wrapper;
}

async function writeLateRollbackFileWrapper(
  directory: string,
  targetRecord: string,
): Promise<string> {
  const wrapper = path.join(directory, `git-late-rollback-file-${Date.now().toString(36)}.mjs`);
  const state = path.join(directory, "fail-worktree-git-dir");
  const source = `#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const args = process.argv.slice(2);
if (
  existsSync(${JSON.stringify(state)}) &&
  args[0] === "rev-parse" &&
  args.includes("--git-dir")
) {
  unlinkSync(${JSON.stringify(state)});
  process.stderr.write("simulated post-add setup failure\\n");
  process.exit(1);
}
const capturedWorktree = args.find((arg) => arg.startsWith("--work-tree="));
if (args.includes("status") && capturedWorktree && existsSync(${JSON.stringify(targetRecord)})) {
  const target = capturedWorktree.slice("--work-tree=".length);
  writeFileSync(join(target, "late-sentinel.txt"), "late data must survive\\n");
}

const result = spawnSync("/usr/bin/git", args, {
  cwd: process.cwd(),
  encoding: "utf8",
  env: process.env,
});
if (result.stdout) process.stdout.write(result.stdout);
if (result.stderr) process.stderr.write(result.stderr);
if (result.error) {
  process.stderr.write(String(result.error));
  process.exit(1);
}
if (args[0] === "worktree" && args[1] === "add" && result.status === 0) {
  const separator = args.indexOf("--");
  const target = separator >= 0 ? args[separator + 1] : undefined;
  if (!target) process.exit(2);
  writeFileSync(${JSON.stringify(targetRecord)}, target);
  writeFileSync(${JSON.stringify(state)}, "fail next worktree rev-parse\\n");
}
process.exit(result.status ?? 1);
`;
  await fs.writeFile(wrapper, source, { encoding: "utf8", mode: 0o700 });
  return wrapper;
}

async function writeCapturedCheckoutReplacementWrapper(
  directory: string,
  movedRecord: string,
): Promise<string> {
  const wrapper = path.join(directory, `git-captured-replacement-${Date.now().toString(36)}.mjs`);
  const source = `#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import {
  copyFileSync,
  mkdirSync,
  renameSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";

const args = process.argv.slice(2);
const result = spawnSync("/usr/bin/git", args, {
  cwd: process.cwd(),
  encoding: "utf8",
  env: process.env,
});
if (result.stdout) process.stdout.write(result.stdout);
if (result.stderr) process.stderr.write(result.stderr);
if (result.error) {
  process.stderr.write(String(result.error));
  process.exit(1);
}

const capturedWorktree = args.find((arg) => arg.startsWith("--work-tree="));
if (result.status === 0 && args.includes("status") && capturedWorktree) {
  const target = capturedWorktree.slice("--work-tree=".length);
  const moved = target + "-moved";
  renameSync(target, moved);
  mkdirSync(target);
  copyFileSync(join(moved, ".git"), join(target, ".git"));
  copyFileSync(join(moved, ".gitignore"), join(target, ".gitignore"));
  copyFileSync(join(moved, "README.md"), join(target, "README.md"));
  writeFileSync(join(target, "replacement-sentinel"), "replacement must survive\\n");
  writeFileSync(${JSON.stringify(movedRecord)}, moved);
}
process.exit(result.status ?? 1);
`;
  await fs.writeFile(wrapper, source, { encoding: "utf8", mode: 0o700 });
  return wrapper;
}

async function writeWorktreeRemoveObserver(
  directory: string,
  invocationRecord: string,
): Promise<string> {
  const wrapper = path.join(directory, `git-remove-observer-${Date.now().toString(36)}.mjs`);
  const source = `#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { writeFileSync } from "node:fs";

const args = process.argv.slice(2);
if (args[0] === "worktree" && args[1] === "remove") {
  writeFileSync(${JSON.stringify(invocationRecord)}, JSON.stringify(args));
}
const result = spawnSync("/usr/bin/git", args, {
  cwd: process.cwd(),
  encoding: "utf8",
  env: process.env,
});
if (result.stdout) process.stdout.write(result.stdout);
if (result.stderr) process.stderr.write(result.stderr);
if (result.error) {
  process.stderr.write(String(result.error));
  process.exit(1);
}
process.exit(result.status ?? 1);
`;
  await fs.writeFile(wrapper, source, { encoding: "utf8", mode: 0o700 });
  return wrapper;
}

test("parseGitStatus handles NUL-delimited paths and rename pairs", () => {
  const raw = [
    "# branch.oid 1234567890abcdef",
    "# branch.head main",
    "# branch.upstream origin/main",
    "# branch.ab +2 -3",
    "1 .M N... 100644 100644 100644 a a tab\tname.txt",
    "2 R. N... 100644 100644 100644 a b R100 new\nname.txt",
    "old\nname.txt",
    "? untracked\nfile.txt",
    "! ignored\nfile.txt",
    "",
  ].join("\u0000");

  assert.deepEqual(parseGitStatus(raw), {
    branch: "main",
    detached: false,
    unborn: false,
    uncommitted: 3,
    ignored: 1,
    ignoredPaths: ["ignored\nfile.txt"],
    upstream: "origin/main",
    ahead: 2,
    behind: 3,
  });
});

test("parseRemoteRefs resolves a non-origin default and omits symbolic HEAD refs", () => {
  const raw = [
    "refs/remotes/upstream/HEAD",
    "refs/remotes/upstream/main",
    "\nrefs/remotes/upstream/main",
    "",
    "\nrefs/remotes/upstream/topic",
    "",
    "\n",
  ].join("\u0000");
  assert.deepEqual(parseRemoteRefs(raw), {
    branches: ["upstream/main", "upstream/topic"],
    defaultBranch: "main",
  });
});

test("review parsers preserve unusual paths, staged state, and rename statistics", () => {
  const status = [
    "# branch.head main",
    "1 MM N... 100644 100644 100644 a b tab\tname.txt",
    "2 R. N... 100644 100644 100644 a b R100 new\nname.txt",
    "old\nname.txt",
    "? untracked.txt",
    "",
  ].join("\u0000");
  assert.deepEqual(parseGitReviewStatus(status), [
    {
      path: "new\nname.txt",
      previousPath: "old\nname.txt",
      status: "renamed",
      staged: true,
      unstaged: false,
    },
    {
      path: "tab\tname.txt",
      status: "modified",
      staged: true,
      unstaged: true,
    },
    {
      path: "untracked.txt",
      status: "untracked",
      staged: false,
      unstaged: true,
    },
  ]);

  assert.deepEqual(parseGitNumstat("2\t1\tplain.txt\u00003\t0\t\u0000old.txt\u0000new.txt\u0000"), [
    { path: "plain.txt", additions: 2, deletions: 1, binary: false },
    { path: "new.txt", additions: 3, deletions: 0, binary: false },
  ]);
  assert.deepEqual(
    parseGitNameStatus(
      "M\u0000plain.txt\u0000R100\u0000old name.txt\u0000new name.txt\u0000D\u0000gone.txt\u0000",
    ),
    [
      { path: "gone.txt", status: "deleted", staged: false, unstaged: false },
      {
        path: "new name.txt",
        previousPath: "old name.txt",
        status: "renamed",
        staged: false,
        unstaged: false,
      },
      { path: "plain.txt", status: "modified", staged: false, unstaged: false },
    ],
  );
});

test("GitService reads NUL-safe status and executes unusual branch names without a shell", async (t) => {
  const repository = await createRepository(t);
  const service = new GitService({ cacheTtlMs: 0 });
  await fs.writeFile(path.join(repository, "tab\tname.txt"), "tab\n", "utf8");
  await fs.writeFile(path.join(repository, "line\nbreak.txt"), "line\n", "utf8");

  const status = await service.info(repository);
  assert.equal(status.isRepo, true);
  assert.equal(status.branch, "main");
  assert.equal(status.uncommitted, 2);

  const marker = path.join(repository, "SHOULD_NOT_EXIST");
  const unusualBranch = "feature/safe;touch-SHOULD_NOT_EXIST";
  await service.createBranch(repository, unusualBranch);
  assert.equal(await git(repository, ["branch", "--show-current"]), unusualBranch);
  await assert.rejects(fs.access(marker));

  await service.checkout(repository, "main");
  assert.equal(await git(repository, ["branch", "--show-current"]), "main");
  await git(repository, ["update-ref", "refs/remotes/origin/remote-only", "HEAD"]);
  await assert.rejects(
    service.checkout(repository, "remote-only"),
    (error) => error instanceof GitServiceError && error.code === "invalid_ref",
  );
  assert.equal(
    await git(repository, ["show-ref", "--verify", "--quiet", "refs/heads/remote-only"]).catch(
      () => "missing",
    ),
    "missing",
  );

  await assert.rejects(
    service.createBranch(repository, "-invalid"),
    (error) => error instanceof GitServiceError && error.code === "invalid_ref",
  );
});

test("GitService aborts an admitted repository read when its renderer owner is invalidated", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const marker = path.join(root, "git-read-started");
  const wrapper = path.join(root, "git-read-abort.mjs");
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { writeFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `const marker = ${JSON.stringify(marker)};`,
      "const args = process.argv.slice(2);",
      "if (args[0] === 'rev-parse' && args[1] === '--is-inside-work-tree') {",
      "  writeFileSync(marker, 'started\\n');",
      "  setInterval(() => undefined, 1000);",
      "} else {",
      "  const result = spawnSync('/usr/bin/git', args, { env: process.env, stdio: 'inherit' });",
      "  if (result.error) throw result.error;",
      "  process.exit(result.status ?? 1);",
      "}",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  const service = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
    readTimeoutMs: 5_000,
  });
  const controller = new AbortController();
  const operation = service.info(repository, controller.signal);

  let started = false;
  for (let attempt = 0; attempt < 100; attempt += 1) {
    try {
      await fs.access(marker);
      started = true;
      break;
    } catch {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
  }
  assert.equal(started, true);
  controller.abort();

  await assert.rejects(
    operation,
    (error) => error instanceof GitServiceError && error.code === "aborted",
  );
});

test("GitService reports remotes, upstream divergence, default branch, and remote refs", async (t) => {
  const root = await temporaryDirectory(t);
  const remote = path.join(root, "remote.git");
  const repository = path.join(root, "primary");
  const peer = path.join(root, "peer");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await fs.mkdir(repository);
  await git(repository, ["init", "--initial-branch=main"]);
  await git(repository, ["config", "user.email", "aiden@example.test"]);
  await git(repository, ["config", "user.name", "Aiden Test"]);
  await fs.writeFile(path.join(repository, "base.txt"), "base\n", "utf8");
  await git(repository, ["add", "base.txt"]);
  await git(repository, ["commit", "-m", "Base"]);
  await git(repository, ["remote", "add", "origin", remote]);
  await git(repository, ["push", "-u", "origin", "main"]);
  await git(repository, ["remote", "set-head", "origin", "--auto"]);

  await fs.writeFile(path.join(repository, "local.txt"), "local\n", "utf8");
  await git(repository, ["add", "local.txt"]);
  await git(repository, ["commit", "-m", "Local"]);

  await git(root, ["clone", remote, peer]);
  await git(peer, ["config", "user.email", "peer@example.test"]);
  await git(peer, ["config", "user.name", "Peer Test"]);
  await fs.writeFile(path.join(peer, "remote.txt"), "remote\n", "utf8");
  await git(peer, ["add", "remote.txt"]);
  await git(peer, ["commit", "-m", "Remote"]);
  await git(peer, ["push", "origin", "main"]);
  await git(repository, ["fetch", "origin"]);

  const service = new GitService({ cacheTtlMs: 0 });
  const info = await service.info(repository);
  assert.equal(info.upstream, "origin/main");
  assert.equal(info.ahead, 1);
  assert.equal(info.behind, 1);
  assert.equal(info.defaultBranch, "main");
  assert.equal(info.hasRemote, true);

  const branches = await service.branches(repository);
  assert.deepEqual(branches.branches, ["main"]);
  assert.deepEqual(branches.remoteBranches, ["origin/main"]);
});

test("GitService pushes an immutable reviewed head to an explicit remote branch without fetching", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  const logPath = path.join(root, "git-commands.log");
  const wrapper = path.join(root, "git-log-wrapper.mjs");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "upstream", remote]);
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { appendFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `appendFileSync(${JSON.stringify(logPath)}, process.argv.slice(2).join(' ') + '\\n');`,
      "const result = spawnSync('git', process.argv.slice(2), { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  await git(repository, ["config", "push.recurseSubmodules", "only"]);
  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });
  const capability = await service.pushCapability(repository);
  assert.equal(capability.allowed, true);
  assert.equal(capability.suggestedRemote, "upstream");
  assert.equal(capability.destinationBranch, "main");

  const result = await service.push(repository, {
    destinationBranch: "review/main",
    expectedBranch: capability.branch!,
    expectedHead: capability.expectedHead!,
    expectedRemoteIdentity: capability.remoteIdentities.upstream!,
    remote: "upstream",
    setUpstream: false,
  });
  assert.equal(result.remote, "upstream");
  assert.equal(result.destinationBranch, "review/main");
  assert.equal(
    await git(remote, ["show-ref", "--verify", "--hash", "refs/heads/review/main"]),
    capability.expectedHead,
  );
  await git(repository, ["config", "push.recurseSubmodules", "on-demand"]);
  await service.push(repository, {
    destinationBranch: "review/on-demand",
    expectedBranch: capability.branch!,
    expectedHead: capability.expectedHead!,
    expectedRemoteIdentity: capability.remoteIdentities.upstream!,
    remote: "upstream",
    setUpstream: false,
  });
  assert.equal(
    await git(remote, ["show-ref", "--verify", "--hash", "refs/heads/review/on-demand"]),
    capability.expectedHead,
  );
  const commands = await fs.readFile(logPath, "utf8");
  assert.match(
    commands,
    /push --porcelain --no-force --no-mirror --no-prune --no-follow-tags --no-recurse-submodules -- aiden-reviewed-[0-9a-f-]+ [0-9a-f]+:refs\/heads\/review\/main/,
  );
  assert.doesNotMatch(commands, /(^|\s)fetch(\s|$)/m);
  assert.doesNotMatch(commands, /\+[0-9a-f]+:refs\/heads\/review\/main/);
});

test("GitService runs pre-push once with the reviewed remote name, URL, and ref update", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  const hookLog = path.join(root, "pre-push.json");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  const service = new GitService({ cacheTtlMs: 0 });
  const capability = await service.pushCapability(repository);
  const destinationRef = "refs/heads/review/hook";
  const expectedStdin =
    [
      capability.expectedHead,
      capability.expectedHead,
      destinationRef,
      "0".repeat(capability.expectedHead!.length),
    ].join(" ") + "\n";
  const expectedRecord = {
    args: ["origin", remote],
    stdin: expectedStdin,
  };
  await fs.writeFile(
    path.join(repository, ".git", "hooks", "pre-push"),
    [
      "#!/usr/bin/env node",
      "import { readFileSync, writeFileSync } from 'node:fs';",
      `const expected = ${JSON.stringify(expectedRecord)};`,
      "const actual = { args: process.argv.slice(2), stdin: readFileSync(0, 'utf8') };",
      `writeFileSync(${JSON.stringify(hookLog)}, JSON.stringify(actual));`,
      "if (JSON.stringify(actual) !== JSON.stringify(expected)) {",
      "  console.error('pre-push received different reviewed push metadata');",
      "  process.exit(41);",
      "}",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );

  await service.push(repository, {
    destinationBranch: "review/hook",
    expectedBranch: capability.branch!,
    expectedHead: capability.expectedHead!,
    expectedRemoteIdentity: capability.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: false,
  });

  assert.deepEqual(JSON.parse(await fs.readFile(hookLog, "utf8")), expectedRecord);
  assert.equal(await git(remote, ["rev-parse", destinationRef]), capability.expectedHead);

  const noOpRecord = { args: ["origin", remote], stdin: "" };
  await fs.writeFile(
    path.join(repository, ".git", "hooks", "pre-push"),
    [
      "#!/usr/bin/env node",
      "import { readFileSync, writeFileSync } from 'node:fs';",
      `const expected = ${JSON.stringify(noOpRecord)};`,
      "const actual = { args: process.argv.slice(2), stdin: readFileSync(0, 'utf8') };",
      `writeFileSync(${JSON.stringify(hookLog)}, JSON.stringify(actual));`,
      "if (JSON.stringify(actual) !== JSON.stringify(expected)) {",
      "  console.error('pre-push received a fabricated no-op ref update');",
      "  process.exit(42);",
      "}",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  await service.push(repository, {
    destinationBranch: "review/hook",
    expectedBranch: capability.branch!,
    expectedHead: capability.expectedHead!,
    expectedRemoteIdentity: capability.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: false,
  });
  assert.deepEqual(JSON.parse(await fs.readFile(hookLog, "utf8")), noOpRecord);
});

test("GitService keeps pre-push and receive-pack on one remote advertisement", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  await git(repository, ["push", "origin", "main"]);
  await fs.writeFile(path.join(repository, "step.txt"), "B\n");
  await git(repository, ["add", "step.txt"]);
  await git(repository, ["commit", "-m", "Commit B"]);
  const commitB = await git(repository, ["rev-parse", "HEAD"]);
  await fs.writeFile(path.join(repository, "step.txt"), "C\n");
  await git(repository, ["commit", "-am", "Commit C"]);
  await fs.writeFile(
    path.join(repository, ".git", "hooks", "pre-push"),
    [
      "#!/usr/bin/env node",
      "const { spawnSync } = require('node:child_process');",
      `const result = spawnSync('git', ['push', '--no-verify', 'origin', ${JSON.stringify(`${commitB}:refs/heads/main`)}], { env: process.env, stdio: 'inherit' });`,
      "process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  const service = new GitService({ cacheTtlMs: 0 });
  const capability = await service.pushCapability(repository);

  await assert.rejects(
    service.push(repository, {
      destinationBranch: "main",
      expectedBranch: capability.branch!,
      expectedHead: capability.expectedHead!,
      expectedRemoteIdentity: capability.remoteIdentities.origin!,
      remote: "origin",
      setUpstream: false,
    }),
    (error) => error instanceof GitServiceError && error.code === "command_failed",
  );
  assert.equal(await git(remote, ["rev-parse", "refs/heads/main"]), commitB);
});

test("GitService pushes through a receive-pack-only transport without probing upload-pack", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "push-only.git");
  const transport = path.join(root, "receive-pack-only.cjs");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await fs.writeFile(
    transport,
    [
      "#!/usr/bin/env node",
      "const { spawnSync } = require('node:child_process');",
      "const [service, repository] = process.argv.slice(2);",
      "if (service !== 'git-receive-pack') { console.error('upload-pack denied'); process.exit(43); }",
      "const result = spawnSync(service, [repository], { env: process.env, stdio: 'inherit' });",
      "process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  await git(repository, ["config", "protocol.ext.allow", "always"]);
  await git(repository, ["remote", "add", "origin", `ext::${transport} %S ${remote}`]);
  const service = new GitService({ cacheTtlMs: 0 });
  const capability = await service.pushCapability(repository);

  await service.push(repository, {
    destinationBranch: "main",
    expectedBranch: capability.branch!,
    expectedHead: capability.expectedHead!,
    expectedRemoteIdentity: capability.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: false,
  });

  assert.equal(await git(remote, ["rev-parse", "refs/heads/main"]), capability.expectedHead);
});

test("GitService retries push capability until branch and HEAD form one snapshot", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const marker = path.join(root, "push-capability-interleaved");
  const wrapper = path.join(root, "git-push-capability-race.mjs");
  const mainHead = await git(repository, ["rev-parse", "HEAD"]);
  await git(repository, ["switch", "-c", "feature"]);
  await fs.writeFile(path.join(repository, "feature.txt"), "feature\n", "utf8");
  await git(repository, ["add", "feature.txt"]);
  await git(repository, ["commit", "-m", "Feature head"]);
  const featureHead = await git(repository, ["rev-parse", "HEAD"]);
  await git(repository, ["switch", "main"]);
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { existsSync, writeFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `const marker = ${JSON.stringify(marker)};`,
      "const args = process.argv.slice(2);",
      "const result = spawnSync('git', args, { cwd: process.cwd(), encoding: 'utf8', env: process.env });",
      "if (args[0] === 'symbolic-ref' && args[1] === '--quiet' && args[2] === 'HEAD' && !existsSync(marker)) {",
      "  writeFileSync(marker, 'switched\\n');",
      "  const switched = spawnSync('git', ['switch', 'feature'], { cwd: process.cwd(), env: process.env, stdio: 'ignore' });",
      "  if (switched.status !== 0) process.exit(switched.status ?? 1);",
      "}",
      "if (result.stdout) process.stdout.write(result.stdout);",
      "if (result.stderr) process.stderr.write(result.stderr);",
      "if (result.error) throw result.error;",
      "process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });
  const capability = await service.pushCapability(repository);

  assert.equal(capability.branch, "feature");
  assert.equal(capability.expectedHead, featureHead);
  assert.notEqual(capability.expectedHead, mainHead);
  assert.equal(await git(repository, ["symbolic-ref", "--short", "HEAD"]), "feature");
});

test("GitService freezes the reviewed push endpoint through timeout reconciliation", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const reviewedRemote = path.join(root, "reviewed.git");
  const replacementRemote = path.join(root, "replacement.git");
  const wrapper = path.join(root, "git-freeze-push-endpoint.mjs");
  await fs.mkdir(reviewedRemote);
  await fs.mkdir(replacementRemote);
  await git(reviewedRemote, ["init", "--bare", "--initial-branch=main"]);
  await git(replacementRemote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", reviewedRemote]);
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { spawnSync } from 'node:child_process';",
      `const replacement = ${JSON.stringify(replacementRemote)};`,
      "const args = process.argv.slice(2);",
      "if (args[0] === 'push') {",
      "  const configEnv = { ...process.env };",
      "  for (const key of Object.keys(configEnv)) if (key.startsWith('GIT_CONFIG_')) delete configEnv[key];",
      "  const changed = spawnSync('git', ['config', 'remote.origin.url', replacement], { env: configEnv, stdio: 'inherit' });",
      "  if (changed.status !== 0) process.exit(changed.status ?? 1);",
      "}",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "if (args[0] === 'push' && result.status === 0) setTimeout(() => process.exit(0), 3000);",
      "else process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  const service = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
    pushTimeoutMs: 1_500,
  });
  const capability = await service.pushCapability(repository);
  const result = await service.push(repository, {
    destinationBranch: "main",
    expectedBranch: capability.branch!,
    expectedHead: capability.expectedHead!,
    expectedRemoteIdentity: capability.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: false,
  });

  assert.match(result.warning ?? "", /stopped responding/);
  assert.equal(
    await git(reviewedRemote, ["rev-parse", "refs/heads/main"]),
    capability.expectedHead,
  );
  await assert.rejects(git(replacementRemote, ["rev-parse", "refs/heads/main"]));
  assert.equal(await git(repository, ["remote", "get-url", "origin"]), replacementRemote);
});

test("GitService neutralizes chained URL rewrites after resolving the reviewed push endpoint", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const reviewedRemote = path.join(root, "reviewed.git");
  const reroutedRemote = path.join(root, "rerouted.git");
  await fs.mkdir(reviewedRemote);
  await fs.mkdir(reroutedRemote);
  await git(reviewedRemote, ["init", "--bare", "--initial-branch=main"]);
  await git(reroutedRemote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["config", `url.${reviewedRemote}.insteadOf`, "aiden-stage-one:"]);
  await git(repository, ["config", `url.${reroutedRemote}.insteadOf`, reviewedRemote]);
  await git(repository, ["remote", "add", "origin", "aiden-stage-one:"]);
  const service = new GitService({ cacheTtlMs: 0 });
  const capability = await service.pushCapability(repository);

  await service.push(repository, {
    destinationBranch: "main",
    expectedBranch: capability.branch!,
    expectedHead: capability.expectedHead!,
    expectedRemoteIdentity: capability.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: false,
  });

  assert.equal(
    await git(reviewedRemote, ["rev-parse", "refs/heads/main"]),
    capability.expectedHead,
  );
  await assert.rejects(git(reroutedRemote, ["rev-parse", "refs/heads/main"]));
});

test("GitService neutralizes pushInsteadOf before a second endpoint rewrite", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const reviewedRemote = path.join(root, "reviewed-push.git");
  const reroutedRemote = path.join(root, "rerouted-push.git");
  await fs.mkdir(reviewedRemote);
  await fs.mkdir(reroutedRemote);
  await git(reviewedRemote, ["init", "--bare", "--initial-branch=main"]);
  await git(reroutedRemote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["config", `url.${reviewedRemote}.pushInsteadOf`, "aiden-push-stage-one:"]);
  await git(repository, ["config", `url.${reroutedRemote}.insteadOf`, reviewedRemote]);
  await git(repository, ["remote", "add", "origin", "aiden-push-stage-one:"]);
  const service = new GitService({ cacheTtlMs: 0 });
  const capability = await service.pushCapability(repository);

  await service.push(repository, {
    destinationBranch: "main",
    expectedBranch: capability.branch!,
    expectedHead: capability.expectedHead!,
    expectedRemoteIdentity: capability.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: false,
  });

  assert.equal(
    await git(reviewedRemote, ["rev-parse", "refs/heads/main"]),
    capability.expectedHead,
  );
  await assert.rejects(git(reroutedRemote, ["rev-parse", "refs/heads/main"]));
});

test("GitService never reconciles a timed-out pre-push hook as a completed transport", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  await git(repository, ["push", "origin", "main"]);
  await fs.writeFile(
    path.join(repository, ".git", "hooks", "pre-push"),
    "#!/usr/bin/env node\nsetTimeout(() => undefined, 2_000);\n",
    { mode: 0o700 },
  );
  const service = new GitService({ cacheTtlMs: 0, pushTimeoutMs: 100 });
  const capability = await service.pushCapability(repository);

  await assert.rejects(
    service.push(repository, {
      destinationBranch: "main",
      expectedBranch: capability.branch!,
      expectedHead: capability.expectedHead!,
      expectedRemoteIdentity: capability.remoteIdentities.origin!,
      remote: "origin",
      setUpstream: false,
    }),
    (error) => error instanceof GitServiceError && error.code === "timeout",
  );
});

test("GitService gives pre-push hooks their own timeout budget while keeping Git transport bounded by pushTimeoutMs", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);

  // 1. A slow repository pre-push hook (700ms) succeeds even when pushTimeoutMs is shorter (400ms)
  // because prePushHookTimeoutMs covers the hook phase.
  await fs.writeFile(
    path.join(repository, ".git", "hooks", "pre-push"),
    "#!/usr/bin/env node\nsetTimeout(() => process.exit(0), 700);\n",
    { mode: 0o700 },
  );
  const hookBudgetService = new GitService({
    cacheTtlMs: 0,
    pushTimeoutMs: 400,
    prePushHookTimeoutMs: 5_000,
  });
  const firstCapability = await hookBudgetService.pushCapability(repository);
  const firstResult = await hookBudgetService.push(repository, {
    destinationBranch: "main",
    expectedBranch: firstCapability.branch!,
    expectedHead: firstCapability.expectedHead!,
    expectedRemoteIdentity: firstCapability.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: false,
  });
  assert.equal(firstResult.warning, undefined);
  assert.equal(await git(remote, ["rev-parse", "refs/heads/main"]), firstCapability.expectedHead);

  // 2. Once the hook finishes, a stalled transport is cut off strictly by pushTimeoutMs (400ms),
  // never inheriting the long prePushHookTimeoutMs (10_000ms).
  await fs.writeFile(path.join(repository, "second.txt"), "second commit\n");
  await git(repository, ["add", "second.txt"]);
  await git(repository, ["commit", "-m", "second commit"]);
  await fs.writeFile(
    path.join(repository, ".git", "hooks", "pre-push"),
    "#!/usr/bin/env node\nsetTimeout(() => process.exit(0), 50);\n",
    { mode: 0o700 },
  );
  const stallWrapper = path.join(root, "git-push-transport-stall.mjs");
  await fs.writeFile(
    stallWrapper,
    [
      "#!/usr/bin/env node",
      "import { spawnSync } from 'node:child_process';",
      "const args = process.argv.slice(2);",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "if (args[0] === 'push' && result.status === 0) setTimeout(() => process.exit(0), 6_000);",
      "else process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  const transportBoundedService = new GitService({
    cacheTtlMs: 0,
    gitBinary: stallWrapper,
    pushTimeoutMs: 400,
    prePushHookTimeoutMs: 10_000,
  });
  const secondCapability = await transportBoundedService.pushCapability(repository);
  const transportStartedAt = Date.now();
  const secondResult = await transportBoundedService.push(repository, {
    destinationBranch: "main",
    expectedBranch: secondCapability.branch!,
    expectedHead: secondCapability.expectedHead!,
    expectedRemoteIdentity: secondCapability.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: false,
  });
  const transportElapsedMs = Date.now() - transportStartedAt;
  assert.match(secondResult.warning ?? "", /stopped responding/i);
  assert.ok(
    transportElapsedMs < 4_500,
    `expected transport deadline (~400ms) instead of hook deadline (10_000ms); took ${transportElapsedMs}ms`,
  );
  assert.equal(await git(remote, ["rev-parse", "refs/heads/main"]), secondCapability.expectedHead);

  // 3. A pre-push hook that stalls past prePushHookTimeoutMs still fails closed with timeout.
  await fs.writeFile(path.join(repository, "third.txt"), "third commit\n");
  await git(repository, ["add", "third.txt"]);
  await git(repository, ["commit", "-m", "third commit"]);
  await fs.writeFile(
    path.join(repository, ".git", "hooks", "pre-push"),
    "#!/usr/bin/env node\nsetTimeout(() => process.exit(0), 3_000);\n",
    { mode: 0o700 },
  );
  const tightHookService = new GitService({
    cacheTtlMs: 0,
    pushTimeoutMs: 2_000,
    prePushHookTimeoutMs: 200,
  });
  const thirdCapability = await tightHookService.pushCapability(repository);
  await assert.rejects(
    tightHookService.push(repository, {
      destinationBranch: "main",
      expectedBranch: thirdCapability.branch!,
      expectedHead: thirdCapability.expectedHead!,
      expectedRemoteIdentity: thirdCapability.remoteIdentities.origin!,
      remote: "origin",
      setUpstream: false,
    }),
    (error) => error instanceof GitServiceError && error.code === "timeout",
  );
  assert.equal(await git(remote, ["rev-parse", "refs/heads/main"]), secondCapability.expectedHead);
});

test("GitService does not treat a rejected push as success when the remote was already exact", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  const wrapper = path.join(root, "git-push-rejected.mjs");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  await git(repository, ["push", "origin", "main"]);
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { spawnSync } from 'node:child_process';",
      "const args = process.argv.slice(2);",
      "if (args[0] === 'push') { console.error('pre-push policy rejected this push'); process.exit(1); }",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });
  const capability = await service.pushCapability(repository);

  await assert.rejects(
    service.push(repository, {
      destinationBranch: "main",
      expectedBranch: capability.branch!,
      expectedHead: capability.expectedHead!,
      expectedRemoteIdentity: capability.remoteIdentities.origin!,
      remote: "origin",
      setUpstream: false,
    }),
    (error) =>
      error instanceof GitServiceError &&
      error.code === "command_failed" &&
      /pre-push policy rejected/.test(error.message),
  );
  assert.equal(await git(remote, ["rev-parse", "refs/heads/main"]), capability.expectedHead);
});

test("GitService explains unavailable push states without widening a nested workspace", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  const nested = path.join(repository, "packages", "app");
  await fs.mkdir(nested, { recursive: true });
  const service = new GitService({ cacheTtlMs: 0 });

  const noRemote = await service.pushCapability(repository);
  assert.equal(noRemote.allowed, false);
  assert.match(noRemote.reason ?? "", /Add a Git remote/);

  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  const nestedCapability = await service.pushCapability(nested);
  assert.equal(nestedCapability.allowed, false);
  assert.equal(nestedCapability.repositoryRoot, false);
  assert.match(nestedCapability.reason ?? "", /repository root/);

  await git(repository, ["switch", "--detach"]);
  const detached = await service.pushCapability(repository);
  assert.equal(detached.allowed, false);
  assert.match(detached.reason ?? "", /local branch/);
});

test("GitService refreshes an existing upstream tracking ref after every reviewed push", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  const service = new GitService({ cacheTtlMs: 0 });

  const initial = await service.pushCapability(repository);
  await service.push(repository, {
    destinationBranch: "main",
    expectedBranch: initial.branch!,
    expectedHead: initial.expectedHead!,
    expectedRemoteIdentity: initial.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: true,
  });
  assert.equal(
    await git(repository, ["rev-parse", "refs/remotes/origin/main"]),
    initial.expectedHead,
  );

  await fs.writeFile(path.join(repository, "second.txt"), "second\n", "utf8");
  await git(repository, ["add", "second.txt"]);
  await git(repository, ["commit", "-m", "Second push"]);
  const second = await service.pushCapability(repository);
  assert.equal(second.upstream, "origin/main");
  assert.equal(second.ahead, 1);
  const result = await service.push(repository, {
    destinationBranch: "main",
    expectedBranch: second.branch!,
    expectedHead: second.expectedHead!,
    expectedRemoteIdentity: second.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: false,
  });

  assert.equal(result.warning, undefined);
  assert.equal(await git(remote, ["rev-parse", "refs/heads/main"]), second.expectedHead);
  assert.equal(
    await git(repository, ["rev-parse", "refs/remotes/origin/main"]),
    second.expectedHead,
  );
  const refreshed = await service.pushCapability(repository);
  assert.equal(refreshed.ahead, 0);
  assert.equal(refreshed.behind, 0);
});

test("GitService never rewinds a tracking ref advanced after the reviewed transport", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  const peer = path.join(root, "peer");
  const wrapper = path.join(root, "git-tracking-race.mjs");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  await git(repository, ["push", "-u", "origin", "main"]);
  await fs.writeFile(path.join(repository, "reviewed.txt"), "reviewed\n", "utf8");
  await git(repository, ["add", "reviewed.txt"]);
  await git(repository, ["commit", "-m", "Reviewed push"]);
  await git(root, ["clone", repository, peer]);
  await git(peer, ["config", "user.email", "peer@example.test"]);
  await git(peer, ["config", "user.name", "Peer Test"]);
  await fs.writeFile(path.join(peer, "newer.txt"), "newer\n", "utf8");
  await git(peer, ["add", "newer.txt"]);
  await git(peer, ["commit", "-m", "Newer remote push"]);
  const newerHead = await git(peer, ["rev-parse", "HEAD"]);
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { spawnSync } from 'node:child_process';",
      `const peer = ${JSON.stringify(peer)};`,
      `const remote = ${JSON.stringify(remote)};`,
      "const args = process.argv.slice(2);",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "if (args[0] === 'push' && result.status === 0) {",
      "  const newerPush = spawnSync('git', ['-C', peer, 'push', remote, 'HEAD:refs/heads/main'], { stdio: 'ignore' });",
      "  if (newerPush.status !== 0) process.exit(newerPush.status ?? 1);",
      "  const refresh = spawnSync('git', ['fetch', 'origin', 'main'], { stdio: 'ignore' });",
      "  if (refresh.status !== 0) process.exit(refresh.status ?? 1);",
      "}",
      "process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });
  const capability = await service.pushCapability(repository);
  const result = await service.push(repository, {
    destinationBranch: "main",
    expectedBranch: capability.branch!,
    expectedHead: capability.expectedHead!,
    expectedRemoteIdentity: capability.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: false,
  });

  assert.match(result.warning ?? "", /could not safely update its local tracking ref/);
  assert.equal(await git(remote, ["rev-parse", "refs/heads/main"]), newerHead);
  assert.equal(await git(repository, ["rev-parse", "refs/remotes/origin/main"]), newerHead);
});

test("GitService preserves remote-scoped receive-pack policy on its frozen alias", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  const receivePack = path.join(root, "reject-receive-pack");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  await fs.writeFile(
    receivePack,
    "#!/bin/sh\necho 'receive-pack policy refused push' >&2\nexit 42\n",
    {
      mode: 0o700,
    },
  );
  await git(repository, ["config", "remote.origin.receivepack", receivePack]);
  const service = new GitService({ cacheTtlMs: 0 });
  const capability = await service.pushCapability(repository);

  await assert.rejects(
    service.push(repository, {
      destinationBranch: "main",
      expectedBranch: capability.branch!,
      expectedHead: capability.expectedHead!,
      expectedRemoteIdentity: capability.remoteIdentities.origin!,
      remote: "origin",
      setUpstream: false,
    }),
    (error) =>
      error instanceof GitServiceError &&
      error.code === "command_failed" &&
      /receive-pack policy/.test(error.message),
  );
  await assert.rejects(git(remote, ["rev-parse", "refs/heads/main"]));
});

test("GitService reconciles bounded post-receive output after the exact ref was pushed", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  await fs.writeFile(
    path.join(remote, "hooks", "post-receive"),
    "#!/usr/bin/env node\nprocess.stderr.write('x'.repeat(8192));\n",
    { mode: 0o700 },
  );
  const service = new GitService({ cacheTtlMs: 0, maxBufferBytes: 1_024 });
  const capability = await service.pushCapability(repository);
  const result = await service.push(repository, {
    destinationBranch: "main",
    expectedBranch: capability.branch!,
    expectedHead: capability.expectedHead!,
    expectedRemoteIdentity: capability.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: false,
  });

  assert.match(result.warning ?? "", /more output than Aiden could retain/);
  assert.equal(await git(remote, ["rev-parse", "refs/heads/main"]), capability.expectedHead);
});

test("GitService rejects stale and non-fast-forward pushes without forcing", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  const peer = path.join(root, "peer");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  const service = new GitService({ cacheTtlMs: 0 });
  const initialCapability = await service.pushCapability(repository);
  await service.push(repository, {
    destinationBranch: "main",
    expectedBranch: initialCapability.branch!,
    expectedHead: initialCapability.expectedHead!,
    expectedRemoteIdentity: initialCapability.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: true,
  });

  await git(repository, ["switch", "-c", "feature"]);
  await assert.rejects(
    service.push(repository, {
      destinationBranch: "main",
      expectedBranch: initialCapability.branch!,
      expectedHead: initialCapability.expectedHead!,
      expectedRemoteIdentity: initialCapability.remoteIdentities.origin!,
      remote: "origin",
      setUpstream: true,
    }),
    (error) => error instanceof GitServiceError && error.code === "stale_snapshot",
  );
  assert.equal(
    await git(repository, ["for-each-ref", "--format=%(upstream:short)", "refs/heads/feature"]),
    "",
  );
  await git(repository, ["switch", "main"]);

  await fs.writeFile(path.join(repository, "local.txt"), "local\n", "utf8");
  await git(repository, ["add", "local.txt"]);
  await git(repository, ["commit", "-m", "Local diverged"]);
  await assert.rejects(
    service.push(repository, {
      destinationBranch: "main",
      expectedBranch: initialCapability.branch!,
      expectedHead: initialCapability.expectedHead!,
      expectedRemoteIdentity: initialCapability.remoteIdentities.origin!,
      remote: "origin",
      setUpstream: false,
    }),
    (error) => error instanceof GitServiceError && error.code === "stale_snapshot",
  );

  await git(root, ["clone", remote, peer]);
  await git(peer, ["config", "user.email", "peer@example.test"]);
  await git(peer, ["config", "user.name", "Peer Test"]);
  await fs.writeFile(path.join(peer, "remote.txt"), "remote\n", "utf8");
  await git(peer, ["add", "remote.txt"]);
  await git(peer, ["commit", "-m", "Remote diverged"]);
  await git(peer, ["push", "origin", "main"]);
  const remoteHead = await git(remote, ["rev-parse", "refs/heads/main"]);
  const divergedCapability = await service.pushCapability(repository);
  await assert.rejects(
    service.push(repository, {
      destinationBranch: "main",
      expectedBranch: divergedCapability.branch!,
      expectedHead: divergedCapability.expectedHead!,
      expectedRemoteIdentity: divergedCapability.remoteIdentities.origin!,
      remote: "origin",
      setUpstream: false,
    }),
    (error) => error instanceof GitServiceError && error.code === "command_failed",
  );
  assert.equal(await git(remote, ["rev-parse", "refs/heads/main"]), remoteHead);
});

test("GitService reconciles a push timeout against the exact remote ref", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  const wrapper = path.join(root, "git-push-timeout.mjs");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { spawnSync } from 'node:child_process';",
      "const args = process.argv.slice(2);",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "if (args[0] === 'push' && result.status === 0) setTimeout(() => process.exit(0), 2000);",
      "else process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  const service = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
    pushTimeoutMs: 500,
  });
  const capability = await service.pushCapability(repository);
  const result = await service.push(repository, {
    destinationBranch: "main",
    expectedBranch: capability.branch!,
    expectedHead: capability.expectedHead!,
    expectedRemoteIdentity: capability.remoteIdentities.origin!,
    remote: "origin",
    setUpstream: false,
  });
  assert.match(result.warning ?? "", /stopped responding/);
  assert.equal(await git(remote, ["rev-parse", "refs/heads/main"]), capability.expectedHead);
});

test("GitService does not mutate upstream configuration after a cancelled push reconciles", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  const marker = path.join(root, "push-finished");
  const wrapper = path.join(root, "git-push-abort.mjs");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { writeFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `const marker = ${JSON.stringify(marker)};`,
      "const args = process.argv.slice(2);",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "if (args[0] === 'push' && result.status === 0) { writeFileSync(marker, 'pushed\\n'); setInterval(() => {}, 1000); }",
      "else process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  const service = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
    pushTimeoutMs: 30_000,
  });
  const capability = await service.pushCapability(repository);
  const controller = new AbortController();
  const operation = service.push(
    repository,
    {
      destinationBranch: "main",
      expectedBranch: capability.branch!,
      expectedHead: capability.expectedHead!,
      expectedRemoteIdentity: capability.remoteIdentities.origin!,
      remote: "origin",
      setUpstream: true,
    },
    controller.signal,
  );

  // Observe rejection immediately; fixture cleanup must not race a live push.
  void operation.catch(() => {});
  try {
    // Wait for the actual remote mutation, not a scheduler-dependent polling count.
    await waitForFile(marker, 15_000);
    controller.abort();
    const result = await operation;
    assert.match(result.warning ?? "", /cancelled request did not change the local upstream/);
    assert.equal(result.upstreamSet, false);
    assert.equal(await git(remote, ["rev-parse", "refs/heads/main"]), capability.expectedHead);
    assert.equal(
      await git(repository, ["for-each-ref", "--format=%(upstream:short)", "refs/heads/main"]),
      "",
    );
  } finally {
    controller.abort();
    await operation.catch(() => {});
  }
});

test("GitService rechecks cancellation after post-push branch reads before setting upstream", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  const pushMarker = path.join(root, "push-finished-before-upstream");
  const readMarker = path.join(root, "post-push-read-started");
  const releaseMarker = path.join(root, "post-push-read-release");
  const wrapper = path.join(root, "git-post-push-read-delay.mjs");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { existsSync, writeFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `const pushMarker = ${JSON.stringify(pushMarker)};`,
      `const readMarker = ${JSON.stringify(readMarker)};`,
      `const releaseMarker = ${JSON.stringify(releaseMarker)};`,
      "const args = process.argv.slice(2);",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "if (args[0] === 'push' && result.status === 0) writeFileSync(pushMarker, 'pushed\\n');",
      "if (existsSync(pushMarker) && args[0] === 'rev-parse' && args[1] === '--verify' && args[2] === 'HEAD') {",
      "  writeFileSync(readMarker, 'reading\\n');",
      "  const deadline = Date.now() + 10000;",
      "  const timer = setInterval(() => {",
      "    if (existsSync(releaseMarker)) { clearInterval(timer); process.exit(result.status ?? 1); }",
      "    if (Date.now() >= deadline) { clearInterval(timer); process.exit(124); }",
      "  }, 10);",
      "} else process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  const service = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
    pushTimeoutMs: 5_000,
  });
  const run = service["run"].bind(service);
  let upstreamMutationAttempts = 0;
  service["run"] = (...args) => {
    if (args[1][0] === "branch" && args[1].some((arg) => arg.startsWith("--set-upstream-to="))) {
      upstreamMutationAttempts += 1;
    }
    return run(...args);
  };
  const capability = await service.pushCapability(repository);
  const controller = new AbortController();
  const operation = service.push(
    repository,
    {
      destinationBranch: "main",
      expectedBranch: capability.branch!,
      expectedHead: capability.expectedHead!,
      expectedRemoteIdentity: capability.remoteIdentities.origin!,
      remote: "origin",
      setUpstream: true,
    },
    controller.signal,
  );

  void operation.catch(() => {});
  try {
    await waitForFile(readMarker, 15_000);
    controller.abort();
    await fs.writeFile(releaseMarker, "released\n");
    const result = await operation;
    assert.match(result.warning ?? "", /cancelled request did not change the local upstream/);
    assert.equal(result.upstreamSet, false);
    assert.equal(
      upstreamMutationAttempts,
      0,
      "post-read cancellation must skip the upstream mutation",
    );
    assert.equal(
      await git(repository, ["for-each-ref", "--format=%(upstream:short)", "refs/heads/main"]),
      "",
    );
  } finally {
    controller.abort();
    try {
      await fs.writeFile(releaseMarker, "released\n");
    } finally {
      await operation.catch(() => {});
    }
  }
});

test("GitService preserves an unknown push outcome when remote verification fails", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  const marker = path.join(root, "push-ran");
  const wrapper = path.join(root, "git-push-unknown.mjs");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { existsSync, writeFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `const marker = ${JSON.stringify(marker)};`,
      "const args = process.argv.slice(2);",
      "if (args[0] === 'ls-remote' && existsSync(marker)) process.exit(1);",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "if (args[0] === 'push' && result.status === 0) { writeFileSync(marker, 'pushed\\n'); setInterval(() => {}, 1000); }",
      "else process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  const service = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
  });
  const capability = await service.pushCapability(repository);
  const controller = new AbortController();
  const operation = service.push(
    repository,
    {
      destinationBranch: "main",
      expectedBranch: capability.branch!,
      expectedHead: capability.expectedHead!,
      expectedRemoteIdentity: capability.remoteIdentities.origin!,
      remote: "origin",
      setUpstream: false,
    },
    controller.signal,
  );

  // Observe rejection immediately; fixture cleanup must not race a live push.
  void operation.catch(() => {});
  try {
    // Wait for the real push to finish and write the marker before interrupting it,
    // so remote verification always runs after the remote update and always fails.
    await waitForFile(marker, 15_000);
    controller.abort();
    await assert.rejects(operation, (error) => {
      assert.equal(error instanceof GitServiceError, true);
      assert.equal((error as GitServiceError).code, "aborted");
      assert.match(
        (error as Error).message,
        /could not determine whether the remote branch was updated/i,
      );
      return true;
    });
    assert.equal(await git(remote, ["rev-parse", "refs/heads/main"]), capability.expectedHead);
  } finally {
    controller.abort();
    await operation.catch(() => {});
  }
});

test("GitService compares the current branch from the merge base and freezes per-file diffs", async (t) => {
  const repository = await createRepository(t);
  const initialHead = await git(repository, ["rev-parse", "HEAD"]);
  await git(repository, ["switch", "-c", "side", initialHead]);
  await fs.writeFile(path.join(repository, "side.txt"), "side\n", "utf8");
  await git(repository, ["add", "side.txt"]);
  await git(repository, ["commit", "-m", "Side commit"]);
  await git(repository, ["switch", "main"]);
  await fs.writeFile(path.join(repository, "main.txt"), "main\n", "utf8");
  await git(repository, ["add", "main.txt"]);
  await git(repository, ["commit", "-m", "Main commit"]);
  const service = new GitService({ cacheTtlMs: 0 });

  const comparison = await service.compare(repository, "refs/heads/side");
  assert.equal(comparison.ahead, 1);
  assert.equal(comparison.behind, 1);
  assert.equal(comparison.mergeBase, initialHead);
  assert.deepEqual(
    comparison.files.map((file) => file.path),
    ["main.txt"],
  );
  const diff = await service.comparisonDiff(repository, {
    expectedHead: comparison.expectedHead,
    expectedTarget: comparison.expectedTarget,
    mergeBase: comparison.mergeBase,
    path: "main.txt",
    targetRef: comparison.targetRef,
  });
  assert.match(diff.patch, /\+main/);

  await fs.writeFile(path.join(repository, "later.txt"), "later\n", "utf8");
  await git(repository, ["add", "later.txt"]);
  await git(repository, ["commit", "-m", "Move comparison head"]);
  await assert.rejects(
    service.comparisonDiff(repository, {
      expectedHead: comparison.expectedHead,
      expectedTarget: comparison.expectedTarget,
      mergeBase: comparison.mergeBase,
      path: "main.txt",
      targetRef: comparison.targetRef,
    }),
    (error) => error instanceof GitServiceError && error.code === "stale_snapshot",
  );
});

test("GitService branch comparison stays inside a nested workspace and rejects unrelated history", async (t) => {
  const repository = await createRepository(t);
  const nested = path.join(repository, "packages", "app");
  await fs.mkdir(nested, { recursive: true });
  await fs.writeFile(path.join(nested, "inside.txt"), "base\n", "utf8");
  await fs.writeFile(path.join(repository, "outside.txt"), "base\n", "utf8");
  await git(repository, ["add", "."]);
  await git(repository, ["commit", "-m", "Nested base"]);
  await git(repository, ["branch", "base"]);
  await fs.writeFile(path.join(nested, "inside.txt"), "changed\n", "utf8");
  await fs.mkdir(path.join(nested, "packages", "app"), { recursive: true });
  await fs.writeFile(path.join(nested, "packages", "app", "deep.txt"), "deep\n", "utf8");
  await fs.writeFile(path.join(repository, "outside.txt"), "changed\n", "utf8");
  await git(repository, ["add", "."]);
  await git(repository, ["commit", "-m", "Scoped changes"]);
  const service = new GitService({ cacheTtlMs: 0 });
  const comparison = await service.compare(nested, "refs/heads/base");
  assert.deepEqual(
    comparison.files.map((file) => file.path),
    ["inside.txt", "packages/app/deep.txt"],
  );
  const nestedDiff = await service.comparisonDiff(nested, {
    expectedHead: comparison.expectedHead,
    expectedTarget: comparison.expectedTarget,
    mergeBase: comparison.mergeBase,
    path: "packages/app/deep.txt",
    targetRef: comparison.targetRef,
  });
  assert.match(nestedDiff.patch, /\+deep/);

  await git(repository, ["switch", "--orphan", "unrelated"]);
  await fs.writeFile(path.join(repository, "unrelated.txt"), "unrelated\n", "utf8");
  await git(repository, ["add", "unrelated.txt"]);
  await git(repository, ["commit", "-m", "Unrelated root"]);
  await git(repository, ["switch", "main"]);
  await assert.rejects(
    service.compare(repository, "refs/heads/unrelated"),
    (error) => error instanceof GitServiceError && error.code === "invalid_ref",
  );
});

test("GitService diff rendering never executes repository textconv commands", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const marker = path.join(root, "textconv-ran");
  const driver = path.join(root, "textconv-driver.mjs");
  await fs.writeFile(
    driver,
    [
      "#!/usr/bin/env node",
      "import { readFileSync, writeFileSync } from 'node:fs';",
      `writeFileSync(${JSON.stringify(marker)}, 'ran\\n');`,
      "if (process.argv[2]) process.stdout.write(readFileSync(process.argv[2]));",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  await git(repository, ["config", "diff.aiden.textconv", driver]);
  await fs.writeFile(path.join(repository, ".gitattributes"), "*.txt diff=aiden\n");
  await fs.writeFile(path.join(repository, "sample.txt"), "base\n");
  await git(repository, ["add", ".gitattributes", "sample.txt"]);
  await git(repository, ["commit", "-m", "Textconv base"]);
  await git(repository, ["branch", "comparison-base"]);

  const service = new GitService({ cacheTtlMs: 0 });
  await fs.writeFile(path.join(repository, "sample.txt"), "working\n");
  const workingReview = await service.review(repository);
  const workingDiff = await service.diff(repository, {
    expectedSnapshot: workingReview.commit.snapshot!,
    path: "sample.txt",
  });
  assert.match(workingDiff.patch, /\+working/);
  await assert.rejects(fs.access(marker));

  await git(repository, ["add", "sample.txt"]);
  await git(repository, ["commit", "-m", "Textconv change"]);
  await fs.rm(marker, { force: true });
  const comparison = await service.compare(repository, "refs/heads/comparison-base");
  const comparisonDiff = await service.comparisonDiff(repository, {
    expectedHead: comparison.expectedHead,
    expectedTarget: comparison.expectedTarget,
    mergeBase: comparison.mergeBase,
    path: "sample.txt",
    targetRef: comparison.targetRef,
  });
  assert.match(comparisonDiff.patch, /\+working/);
  await assert.rejects(fs.access(marker));
});

test("GitService returns workspace review files and bounded per-file diffs", async (t) => {
  const repository = await createRepository(t);
  const service = new GitService({ cacheTtlMs: 0 });
  await fs.writeFile(path.join(repository, "README.md"), "staged\n", "utf8");
  await git(repository, ["add", "README.md"]);
  await fs.writeFile(path.join(repository, "README.md"), "working\n", "utf8");
  await fs.writeFile(path.join(repository, "new file.txt"), "new\ncontent\n", "utf8");

  const review = await service.review(repository);
  assert.equal(review.isRepo, true);
  assert.equal(review.branch, "main");
  assert.equal(review.commit.allowed, true);
  assert.match(review.commit.snapshot ?? "", /^[0-9a-f]{64}$/);
  assert.equal(review.commit.snapshotComplete, true);
  assert.equal(review.commit.repositoryRoot, true);
  assert.deepEqual(review.summary, {
    fileCount: 2,
    additions: 3,
    deletions: 1,
    unavailableStats: 0,
    stagedFiles: 1,
    unstagedFiles: 2,
    conflictedFiles: 0,
  });
  assert.deepEqual(
    review.files.map((file) => ({
      path: file.path,
      status: file.status,
      staged: file.staged,
      unstaged: file.unstaged,
      additions: file.additions,
      deletions: file.deletions,
    })),
    [
      {
        path: "new file.txt",
        status: "untracked",
        staged: false,
        unstaged: true,
        additions: 2,
        deletions: 0,
      },
      {
        path: "README.md",
        status: "modified",
        staged: true,
        unstaged: true,
        additions: 1,
        deletions: 1,
      },
    ],
  );

  const trackedDiff = await service.diff(repository, {
    expectedSnapshot: review.commit.snapshot!,
    path: "README.md",
  });
  assert.match(trackedDiff.patch, /^diff --git/m);
  assert.match(trackedDiff.patch, /^-initial$/m);
  assert.match(trackedDiff.patch, /^\+working$/m);
  const untrackedDiff = await service.diff(repository, {
    expectedSnapshot: review.commit.snapshot!,
    path: "new file.txt",
  });
  assert.match(untrackedDiff.patch, /^--- \/dev\/null$/m);
  assert.match(untrackedDiff.patch, /^\+content$/m);

  await fs.writeFile(path.join(repository, "README.md"), "changed after review\n", "utf8");
  await assert.rejects(
    service.diff(repository, {
      expectedSnapshot: review.commit.snapshot!,
      path: "README.md",
    }),
    (error) => error instanceof GitServiceError && error.code === "stale_snapshot",
  );
});

test("GitService review preserves a nested workspace boundary", async (t) => {
  const repository = await createRepository(t);
  const nested = path.join(repository, "packages", "app");
  await fs.mkdir(nested, { recursive: true });
  await fs.writeFile(path.join(nested, "index.ts"), "export const value = 1;\n", "utf8");
  await git(repository, ["add", "."]);
  await git(repository, ["commit", "-m", "Add nested workspace"]);
  await fs.writeFile(path.join(nested, "index.ts"), "export const value = 2;\n", "utf8");
  await fs.mkdir(path.join(nested, "packages", "app"), { recursive: true });
  await fs.writeFile(
    path.join(nested, "packages", "app", "deep.ts"),
    "export const deep = true;\n",
    "utf8",
  );
  await fs.writeFile(path.join(repository, "outside.txt"), "outside\n", "utf8");

  const service = new GitService({ cacheTtlMs: 0 });
  const review = await service.review(nested);
  assert.equal(review.commit.allowed, false);
  assert.equal(review.commit.repositoryRoot, false);
  assert.match(review.commit.reason ?? "", /repository root/);
  assert.deepEqual(
    review.files.map((file) => file.path),
    ["index.ts", "packages/app/deep.ts"],
  );
  const diff = await service.diff(nested, {
    expectedSnapshot: review.commit.snapshot!,
    path: "index.ts",
  });
  assert.match(diff.patch, /^\+export const value = 2;$/m);
  await assert.rejects(
    service.diff(nested, {
      expectedSnapshot: review.commit.snapshot!,
      path: "../../outside.txt",
    }),
    /inside the workspace/,
  );
});

test("GitService commits all reviewed changes and refuses a stale content snapshot", async (t) => {
  const repository = await createRepository(t);
  const service = new GitService({ cacheTtlMs: 0 });
  await fs.writeFile(path.join(repository, "README.md"), "reviewed\n", "utf8");
  await fs.writeFile(path.join(repository, "new.txt"), "new\n", "utf8");
  const staleReview = await service.review(repository);
  await fs.writeFile(path.join(repository, "README.md"), "changed after review\n", "utf8");

  await assert.rejects(
    service.commit(repository, {
      expectedSnapshot: staleReview.commit.snapshot!,
      message: "Should not commit",
      mode: "all",
    }),
    (error) => error instanceof GitServiceError && error.code === "stale_snapshot",
  );
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Initial commit");

  const currentReview = await service.review(repository);
  const result = await service.commit(repository, {
    expectedSnapshot: currentReview.commit.snapshot!,
    message: "Commit reviewed changes",
    mode: "all",
  });
  assert.equal(result.branch, "main");
  assert.equal(result.subject, "Commit reviewed changes");
  assert.equal(result.remainingChanges, 0);
  assert.match(result.commit, /^[0-9a-f]{40,64}$/);
  assert.equal(await git(repository, ["status", "--porcelain"]), "");
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Commit reviewed changes");
});

test("GitService detects a working-tree write that races isolated staging", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const wrapper = path.join(root, "git-race-wrapper.mjs");
  const marker = path.join(root, "race-triggered");
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { existsSync, writeFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `const repository = ${JSON.stringify(repository)};`,
      `const marker = ${JSON.stringify(marker)};`,
      "const args = process.argv.slice(2);",
      "if (args[0] === 'add' && !existsSync(marker)) {",
      "  writeFileSync(marker, 'triggered\\n');",
      "  writeFileSync(`${repository}/README.md`, 'changed during staging\\n');",
      "}",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  await fs.writeFile(path.join(repository, "README.md"), "reviewed\n", "utf8");
  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });
  const review = await service.review(repository);

  await assert.rejects(
    service.commit(repository, {
      expectedSnapshot: review.commit.snapshot!,
      message: "Must not commit raced contents",
      mode: "all",
    }),
    (error) => error instanceof GitServiceError && error.code === "stale_snapshot",
  );
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Initial commit");
  assert.equal(await git(repository, ["diff", "--cached", "--name-only"]), "");
  assert.equal(
    await fs.readFile(path.join(repository, "README.md"), "utf8"),
    "changed during staging\n",
  );
});

test("GitService staged-only commit preserves unstaged portions", async (t) => {
  const repository = await createRepository(t);
  const service = new GitService({ cacheTtlMs: 0 });
  await fs.writeFile(path.join(repository, "README.md"), "staged version\n", "utf8");
  await git(repository, ["add", "README.md"]);
  await fs.writeFile(path.join(repository, "README.md"), "working version\n", "utf8");
  const review = await service.review(repository);

  const result = await service.commit(repository, {
    expectedSnapshot: review.commit.snapshot!,
    message: "Commit staged version",
    mode: "staged",
  });
  assert.equal(result.remainingChanges, 1);
  assert.equal(await git(repository, ["show", "HEAD:README.md"]), "staged version");
  assert.equal(await fs.readFile(path.join(repository, "README.md"), "utf8"), "working version\n");
});

test("GitService first commit works from an unborn repository", async (t) => {
  const root = await temporaryDirectory(t);
  const repository = path.join(root, "first-commit");
  await fs.mkdir(repository);
  await git(repository, ["init", "--initial-branch=main"]);
  await git(repository, ["config", "user.email", "aiden@example.test"]);
  await git(repository, ["config", "user.name", "Aiden Test"]);
  await fs.writeFile(path.join(repository, "README.md"), "first\n", "utf8");
  const service = new GitService({ cacheTtlMs: 0 });
  const review = await service.review(repository);
  assert.equal(review.commit.allowed, true);

  const result = await service.commit(repository, {
    expectedSnapshot: review.commit.snapshot!,
    message: "First commit",
    mode: "all",
  });
  assert.equal(result.branch, "main");
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "First commit");
});

test("GitService disables commit when a complete content snapshot exceeds its bound", async (t) => {
  const repository = await createRepository(t);
  await fs.writeFile(
    path.join(repository, "README.md"),
    "content exceeds the test snapshot bound\n",
    "utf8",
  );
  const review = await new GitService({
    cacheTtlMs: 0,
    snapshotMaxBytes: 8,
  }).review(repository);
  assert.equal(review.commit.allowed, false);
  assert.equal(review.commit.snapshotComplete, false);
  assert.equal(review.commit.snapshot, undefined);
  assert.match(review.commit.reason ?? "", /too large|unsupported path/);
});

test("GitService leaves the real index untouched when a commit hook refuses changes", async (t) => {
  const repository = await createRepository(t);
  await fs.writeFile(path.join(repository, "README.md"), "blocked\n", "utf8");
  const hook = path.join(repository, ".git", "hooks", "pre-commit");
  await fs.writeFile(hook, "#!/bin/sh\necho blocked-by-test >&2\nexit 1\n", {
    mode: 0o700,
  });
  const service = new GitService({ cacheTtlMs: 0 });
  const review = await service.review(repository);

  await assert.rejects(
    service.commit(repository, {
      expectedSnapshot: review.commit.snapshot!,
      message: "Blocked commit",
      mode: "all",
    }),
    (error) => {
      assert.equal(error instanceof GitServiceError, true);
      assert.match((error as GitServiceError).message, /left the real Git index unchanged/);
      return true;
    },
  );
  assert.equal(await git(repository, ["diff", "--cached", "--name-only"]), "");
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Initial commit");
});

test("GitService rejects a hook-mutated isolated index without touching the real index", async (t) => {
  const repository = await createRepository(t);
  await fs.writeFile(path.join(repository, "README.md"), "selected\n", "utf8");
  const hook = path.join(repository, ".git", "hooks", "pre-commit");
  await fs.writeFile(hook, "#!/bin/sh\ngit reset -q HEAD -- README.md\n", {
    mode: 0o700,
  });
  const service = new GitService({ cacheTtlMs: 0 });
  const review = await service.review(repository);

  await assert.rejects(
    service.commit(repository, {
      expectedSnapshot: review.commit.snapshot!,
      message: "Hook changed selection",
      mode: "all",
    }),
    (error) => error instanceof GitServiceError && error.code === "stale_snapshot",
  );
  assert.equal(await git(repository, ["diff", "--cached", "--name-only"]), "");
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Initial commit");
});

test("GitService reports post-commit hook failure as a successful commit warning", async (t) => {
  const repository = await createRepository(t);
  await fs.writeFile(path.join(repository, "README.md"), "committed\n", "utf8");
  const hook = path.join(repository, ".git", "hooks", "post-commit");
  await fs.writeFile(hook, "#!/bin/sh\necho post-commit-warning >&2\nexit 1\n", { mode: 0o700 });
  const service = new GitService({ cacheTtlMs: 0 });
  const review = await service.review(repository);

  const result = await service.commit(repository, {
    expectedSnapshot: review.commit.snapshot!,
    message: "Commit despite post hook",
    mode: "all",
  });
  assert.match(result.warning ?? "", /post-commit hook/);
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Commit despite post hook");
  assert.equal(await git(repository, ["status", "--porcelain"]), "");
});

test("GitService gives commit hooks the non-editor environment used by git commit -m", async (t) => {
  const repository = await createRepository(t);
  await fs.writeFile(path.join(repository, "README.md"), "noninteractive\n", "utf8");
  const hook = path.join(repository, ".git", "hooks", "pre-commit");
  await fs.writeFile(
    hook,
    "#!/bin/sh\nif [ \"$GIT_EDITOR\" != ':' ]; then echo unexpected-editor >&2; exit 1; fi\n",
    { mode: 0o700 },
  );
  const service = new GitService({ cacheTtlMs: 0 });
  const review = await service.review(repository);

  await service.commit(repository, {
    expectedSnapshot: review.commit.snapshot!,
    message: "Noninteractive hooks",
    mode: "all",
  });
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Noninteractive hooks");
});

test("GitService reconciles a timeout after the exact branch ref was updated", async (t) => {
  const repository = await createRepository(t);
  const wrapper = path.join(path.dirname(repository), "git-update-ref-timeout.mjs");
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { spawnSync } from 'node:child_process';",
      "const args = process.argv.slice(2);",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "if (args[0] === 'update-ref' && result.status === 0) setTimeout(() => process.exit(0), 2000);",
      "else process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  await fs.writeFile(path.join(repository, "README.md"), "timeout reconciled\n", "utf8");
  const service = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
    mutationTimeoutMs: 500,
  });
  const review = await service.review(repository);

  const result = await service.commit(repository, {
    expectedSnapshot: review.commit.snapshot!,
    message: "Reconciled timeout",
    mode: "all",
  });
  assert.match(result.warning ?? "", /stopped responding/);
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Reconciled timeout");
  assert.equal(await git(repository, ["status", "--porcelain"]), "");
});

test("GitService reports an unknown outcome when ref verification also fails", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const marker = path.join(root, "ref-update-ran");
  const wrapper = path.join(root, "git-unknown-ref-outcome.mjs");
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { existsSync, writeFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `const marker = ${JSON.stringify(marker)};`,
      "const args = process.argv.slice(2);",
      "if (args[0] === 'show-ref' && existsSync(marker)) process.exit(2);",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "if (args[0] === 'update-ref' && result.status === 0) {",
      "  writeFileSync(marker, 'updated\\n');",
      "  process.exit(2);",
      "}",
      "process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  await fs.writeFile(path.join(repository, "README.md"), "outcome unknown\n", "utf8");
  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });
  const review = await service.review(repository);

  await assert.rejects(
    service.commit(repository, {
      expectedSnapshot: review.commit.snapshot!,
      message: "Unknown ref outcome",
      mode: "all",
    }),
    (error) => {
      assert.equal(error instanceof GitServiceError, true);
      assert.match((error as Error).message, /could not determine whether the branch was updated/i);
      assert.doesNotMatch((error as Error).message, /No commit was created/);
      return true;
    },
  );
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Unknown ref outcome");
  assert.equal(await git(repository, ["show", ":README.md"]), "initial");
  await assert.rejects(fs.access(path.join(repository, ".git", "index.lock")));
});

test("GitService reconciles an abort after the exact branch ref was updated", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const marker = path.join(root, "update-ref-finished");
  const wrapper = path.join(root, "git-update-ref-abort.mjs");
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { writeFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `const marker = ${JSON.stringify(marker)};`,
      "const args = process.argv.slice(2);",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "if (args[0] === 'update-ref' && result.status === 0) {",
      "  writeFileSync(marker, 'updated\\n');",
      "  setTimeout(() => process.exit(0), 2000);",
      "} else process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  await fs.writeFile(path.join(repository, "README.md"), "abort reconciled\n", "utf8");
  const service = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
    mutationTimeoutMs: 30_000,
  });
  const review = await service.review(repository);
  const controller = new AbortController();
  const operation = service.commit(
    repository,
    {
      expectedSnapshot: review.commit.snapshot!,
      message: "Reconciled abort",
      mode: "all",
    },
    controller.signal,
  );

  await waitForFile(marker, 15_000);
  controller.abort();
  const result = await operation;
  assert.match(result.warning ?? "", /stopped responding/);
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Reconciled abort");
  assert.equal(await git(repository, ["status", "--porcelain"]), "");
});

test("GitService recognizes a candidate in branch ancestry after the ref advances again", async (t) => {
  const repository = await createRepository(t);
  const wrapper = path.join(path.dirname(repository), "git-update-ref-advance.mjs");
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { spawnSync } from 'node:child_process';",
      "const args = process.argv.slice(2);",
      "const run = (nextArgs) => spawnSync('git', nextArgs, { encoding: 'utf8', env: process.env });",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "if (args[0] === 'update-ref' && result.status === 0) {",
      "  const branchRef = args[3];",
      "  const candidate = args[4];",
      "  const tree = run(['rev-parse', `${candidate}^{tree}`]).stdout.trim();",
      "  const advanced = run(['commit-tree', tree, '-p', candidate, '-m', 'Advanced after candidate']).stdout.trim();",
      "  const advancedResult = run(['update-ref', branchRef, advanced, candidate]);",
      "  if (advancedResult.status !== 0) process.exit(advancedResult.status ?? 1);",
      "  setTimeout(() => process.exit(0), 2000);",
      "} else process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  await fs.writeFile(path.join(repository, "README.md"), "candidate contents\n", "utf8");
  const service = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
    mutationTimeoutMs: 500,
  });
  const review = await service.review(repository);

  const result = await service.commit(repository, {
    expectedSnapshot: review.commit.snapshot!,
    message: "Candidate commit",
    mode: "all",
  });
  assert.match(result.warning ?? "", /branch moved again/);
  assert.equal(
    await git(repository, ["merge-base", "--is-ancestor", result.commit, "HEAD"]).then(() => true),
    true,
  );
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Advanced after candidate");
  assert.equal(await git(repository, ["diff", "--cached", "--name-only"]), "README.md");
});

test("GitService holds the worktree HEAD lock through index finalization", async (t) => {
  const repository = await createRepository(t);
  await git(repository, ["branch", "other"]);
  const root = path.dirname(repository);
  const marker = path.join(root, "head-repoint-result");
  const headLock = path.join(repository, ".git", "HEAD.lock");
  const wrapper = path.join(root, "git-head-repoint-race.mjs");
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { existsSync, writeFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `const marker = ${JSON.stringify(marker)};`,
      `const headLock = ${JSON.stringify(headLock)};`,
      "const args = process.argv.slice(2);",
      "if (args[0] === 'symbolic-ref' && args[1] === '--quiet' && existsSync(headLock) && !existsSync(marker)) {",
      "  const repoint = spawnSync('git', ['symbolic-ref', 'HEAD', 'refs/heads/other'], { env: process.env, stdio: 'ignore' });",
      "  writeFileSync(marker, String(repoint.status ?? 1));",
      "}",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  await fs.writeFile(path.join(repository, "README.md"), "head guarded\n", "utf8");
  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });
  const review = await service.review(repository);

  const result = await service.commit(repository, {
    expectedSnapshot: review.commit.snapshot!,
    message: "Guard HEAD finalization",
    mode: "all",
  });
  assert.equal(await fs.readFile(marker, "utf8").then((value) => Number(value) !== 0), true);
  assert.equal(result.warning, undefined);
  assert.equal(await git(repository, ["branch", "--show-current"]), "main");
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Guard HEAD finalization");
  assert.equal(await git(repository, ["status", "--porcelain"]), "");
  await assert.rejects(fs.access(headLock));
});

test("GitService holds the checked-out branch ref lock through index finalization", async (t) => {
  const repository = await createRepository(t);
  const initialHead = await git(repository, ["rev-parse", "HEAD"]);
  const root = path.dirname(repository);
  const marker = path.join(root, "branch-repoint-result");
  const refLock = path.join(repository, ".git", "refs", "heads", "main.lock");
  const wrapper = path.join(root, "git-branch-repoint-race.mjs");
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { existsSync, writeFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `const marker = ${JSON.stringify(marker)};`,
      `const refLock = ${JSON.stringify(refLock)};`,
      `const initialHead = ${JSON.stringify(initialHead)};`,
      "const args = process.argv.slice(2);",
      "if (args[0] === 'symbolic-ref' && args[1] === '--quiet' && existsSync(refLock) && !existsSync(marker)) {",
      "  const repoint = spawnSync('git', ['update-ref', 'refs/heads/main', initialHead], { env: process.env, stdio: 'ignore' });",
      "  writeFileSync(marker, String(repoint.status ?? 1));",
      "}",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  await fs.writeFile(path.join(repository, "README.md"), "branch ref guarded\n", "utf8");
  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });
  const review = await service.review(repository);

  const result = await service.commit(repository, {
    expectedSnapshot: review.commit.snapshot!,
    message: "Guard branch ref finalization",
    mode: "all",
  });
  assert.equal(await fs.readFile(marker, "utf8").then((value) => Number(value) !== 0), true);
  assert.equal(result.warning, undefined);
  assert.equal(
    await git(repository, ["log", "-1", "--format=%s"]),
    "Guard branch ref finalization",
  );
  assert.equal(await git(repository, ["status", "--porcelain"]), "");
  await assert.rejects(fs.access(refLock));
});

test("GitService leaves the remaining-change count unknown when status refresh fails", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const marker = path.join(root, "commit-ref-updated");
  const wrapper = path.join(root, "git-status-failure.mjs");
  await fs.writeFile(
    wrapper,
    [
      "#!/usr/bin/env node",
      "import { existsSync, writeFileSync } from 'node:fs';",
      "import { spawnSync } from 'node:child_process';",
      `const marker = ${JSON.stringify(marker)};`,
      "const args = process.argv.slice(2);",
      "if (args[0] === 'status' && existsSync(marker)) process.exit(1);",
      "const result = spawnSync('git', args, { env: process.env, stdio: 'inherit' });",
      "if (result.error) throw result.error;",
      "if (args[0] === 'update-ref' && result.status === 0) writeFileSync(marker, 'updated\\n');",
      "process.exit(result.status ?? 1);",
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  await fs.writeFile(path.join(repository, "README.md"), "status unavailable\n", "utf8");
  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });
  const review = await service.review(repository);

  const result = await service.commit(repository, {
    expectedSnapshot: review.commit.snapshot!,
    message: "Unknown remaining count",
    mode: "all",
  });
  assert.equal(result.remainingChanges, undefined);
  assert.match(result.warning ?? "", /remaining-change count/);
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Unknown remaining count");
});

test("GitService commits through the linked worktree's own index", async (t) => {
  const repository = await createRepository(t);
  const linked = path.join(path.dirname(repository), "linked");
  await git(repository, ["worktree", "add", "-b", "linked", linked]);
  await fs.writeFile(path.join(linked, "README.md"), "linked change\n", "utf8");
  const service = new GitService({ cacheTtlMs: 0 });
  const review = await service.review(linked);

  const result = await service.commit(linked, {
    expectedSnapshot: review.commit.snapshot!,
    message: "Commit linked worktree",
    mode: "all",
  });
  assert.equal(result.branch, "linked");
  assert.equal(await git(linked, ["status", "--porcelain"]), "");
  assert.equal(await git(linked, ["log", "-1", "--format=%s"]), "Commit linked worktree");
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Initial commit");
});

test("GitService refuses commit while another process owns the real index lock", async (t) => {
  const repository = await createRepository(t);
  await fs.writeFile(path.join(repository, "README.md"), "locked\n", "utf8");
  const service = new GitService({ cacheTtlMs: 0 });
  const review = await service.review(repository);
  const lockPath = path.join(repository, ".git", "index.lock");
  await fs.writeFile(lockPath, "owned elsewhere", "utf8");
  t.after(() => fs.unlink(lockPath).catch(() => undefined));

  await assert.rejects(
    service.commit(repository, {
      expectedSnapshot: review.commit.snapshot!,
      message: "Must not commit",
      mode: "all",
    }),
    /index is busy/,
  );
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "Initial commit");
});

test("GitService compare-and-swaps HEAD instead of overwriting an external ref update", async (t) => {
  const repository = await createRepository(t);
  await fs.writeFile(path.join(repository, "README.md"), "selected\n", "utf8");
  const hook = path.join(repository, ".git", "hooks", "pre-commit");
  await fs.writeFile(
    hook,
    [
      "#!/bin/sh",
      "parent=$(git rev-parse HEAD)",
      "tree=$(git rev-parse 'HEAD^{tree}')",
      'external=$(git commit-tree "$tree" -p "$parent" -m \'External commit\')',
      'git update-ref refs/heads/main "$external" "$parent"',
      "",
    ].join("\n"),
    { mode: 0o700 },
  );
  const service = new GitService({ cacheTtlMs: 0 });
  const review = await service.review(repository);

  await assert.rejects(
    service.commit(repository, {
      expectedSnapshot: review.commit.snapshot!,
      message: "Must not replace external commit",
      mode: "all",
    }),
    /No commit was created/,
  );
  assert.equal(await git(repository, ["log", "-1", "--format=%s"]), "External commit");
  assert.equal(await git(repository, ["diff", "--cached", "--name-only"]), "");
});

test("GitService review expands untracked folders into editable files", async (t) => {
  const repository = await createRepository(t);
  await fs.mkdir(path.join(repository, "src"));
  await fs.writeFile(
    path.join(repository, "src", "new.ts"),
    "export const added = true;\n",
    "utf8",
  );

  const service = new GitService({ cacheTtlMs: 0 });
  const review = await service.review(repository);
  assert.deepEqual(
    review.files.map((file) => file.path),
    ["src/new.ts"],
  );
  const diff = await service.diff(repository, {
    expectedSnapshot: review.commit.snapshot!,
    path: "src/new.ts",
  });
  assert.match(diff.patch, /^\+export const added = true;$/m);
});

test("GitService reviews an untracked symlink as the link Git will commit", async (t) => {
  const repository = await createRepository(t);
  const outside = path.join(path.dirname(repository), "outside-target.txt");
  await fs.writeFile(outside, "outside file contents\n", "utf8");
  await fs.symlink(outside, path.join(repository, "linked.txt"));

  const service = new GitService({ cacheTtlMs: 0 });
  const review = await service.review(repository);
  assert.equal(review.files[0]?.additions, 1);
  const diff = await service.diff(repository, {
    expectedSnapshot: review.commit.snapshot!,
    path: "linked.txt",
  });
  assert.match(diff.patch, /new file mode 120000/);
  assert.match(
    diff.patch,
    new RegExp(`^\\+${outside.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}$`, "m"),
  );
  assert.doesNotMatch(diff.patch, /outside file contents/);

  await service.commit(repository, {
    expectedSnapshot: review.commit.snapshot!,
    message: "Add reviewed symlink",
    mode: "all",
  });
  assert.match(await git(repository, ["ls-tree", "HEAD", "linked.txt"]), /^120000 blob /);
  assert.equal(await git(repository, ["show", "HEAD:linked.txt"]), outside);
});

test("GitService reviews untracked regular-file modes, newlines, and literal path characters exactly", async (t) => {
  const repository = await createRepository(t);
  const executablePath = path.join(repository, "tool.sh");
  const backslashName = "back\\slash.txt";
  await fs.writeFile(executablePath, "#!/bin/sh\nprintf ready", "utf8");
  await fs.chmod(executablePath, 0o755);
  await fs.writeFile(path.join(repository, backslashName), "literal path\n", "utf8");
  const service = new GitService({ cacheTtlMs: 0 });

  let review = await service.review(repository);
  let executableDiff = await service.diff(repository, {
    expectedSnapshot: review.commit.snapshot!,
    path: "tool.sh",
  });
  assert.match(executableDiff.patch, /new file mode 100755/);
  assert.match(executableDiff.patch, /\\ No newline at end of file/);
  const literalPathDiff = await service.diff(repository, {
    expectedSnapshot: review.commit.snapshot!,
    path: backslashName,
  });
  assert.match(
    literalPathDiff.patch,
    /^diff --git "a\/back\\\\slash\.txt" "b\/back\\\\slash\.txt"$/m,
  );
  assert.doesNotMatch(literalPathDiff.patch, /a\/back\/slash\.txt/);

  await git(repository, ["config", "core.fileMode", "false"]);
  review = await service.review(repository);
  executableDiff = await service.diff(repository, {
    expectedSnapshot: review.commit.snapshot!,
    path: "tool.sh",
  });
  assert.match(executableDiff.patch, /new file mode 100644/);
  await service.commit(repository, {
    expectedSnapshot: review.commit.snapshot!,
    message: "Add reviewed regular files",
    mode: "all",
  });
  assert.match(await git(repository, ["ls-tree", "HEAD", "tool.sh"]), /^100644 blob /);
});

test("GitService review uses final working contents for staged-and-edited files before the first commit", async (t) => {
  const root = await temporaryDirectory(t);
  const repository = path.join(root, "unborn-review");
  await fs.mkdir(repository);
  await git(repository, ["init", "--initial-branch=main"]);
  await fs.writeFile(path.join(repository, "first.txt"), "staged\n", "utf8");
  await git(repository, ["add", "first.txt"]);
  await fs.writeFile(path.join(repository, "first.txt"), "working\ncopy\n", "utf8");

  const review = await new GitService({ cacheTtlMs: 0 }).review(repository);
  assert.equal(review.branch, "main");
  assert.deepEqual(review.summary, {
    fileCount: 1,
    additions: 2,
    deletions: 0,
    unavailableStats: 0,
    stagedFiles: 1,
    unstagedFiles: 1,
    conflictedFiles: 0,
  });
  assert.equal(review.files[0]?.additions, 2);
});

test("GitService marks an oversized review diff as truncated", async (t) => {
  const repository = await createRepository(t);
  await fs.writeFile(path.join(repository, "README.md"), `${"changed line\n".repeat(300)}`, "utf8");
  const service = new GitService({ cacheTtlMs: 0, maxBufferBytes: 700 });
  const review = await service.review(repository);
  const diff = await service.diff(repository, {
    expectedSnapshot: review.commit.snapshot!,
    path: "README.md",
  });
  assert.equal(diff.truncated, true);
  assert.match(diff.patch, /^diff --git/m);
});

test("GitService serializes mutations by common directory", async (t) => {
  const repository = await createRepository(t);
  const service = new GitService({ cacheTtlMs: 0 });

  await Promise.all([
    service.createBranch(repository, "feature/first"),
    service.createBranch(repository, "feature/second"),
  ]);

  const refs = (
    await git(repository, ["for-each-ref", "--format=%(refname:short)", "refs/heads/feature"])
  ).split("\n");
  assert.deepEqual(refs.sort(), ["feature/first", "feature/second"]);

  await assert.rejects(service.createBranch(repository, "feature/first"));
  await service.createBranch(repository, "feature/after-failure");
  assert.equal(await git(repository, ["branch", "--show-current"]), "feature/after-failure");
});

test("GitService creates, lists, and removes managed worktrees", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const service = new GitService({ cacheTtlMs: 0 });

  const created = await service.createWorktree(repository, root, "codex/isolated");
  assert.equal(created.branch, "codex/isolated");
  assert.equal(created.current, true);
  assert.equal(path.relative(await fs.realpath(root), created.path).startsWith(".."), false);
  assert.equal((await fs.stat(created.path)).isDirectory(), true);
  assert.equal(
    (await fs.readFile(path.join(created.worktreeGitDir, "aiden-owner"), "utf8")).trim(),
    created.ownershipToken,
  );
  assert.equal(
    await service.managedWorktreeUsable(
      repository,
      created.path,
      created.branch,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    true,
  );
  assert.equal(await git(repository, ["branch", "--show-current"]), "main");

  const worktrees = await service.worktrees(repository);
  assert.equal(worktrees.length, 2);
  assert.equal(
    worktrees.some((worktree) => worktree.branch === "codex/isolated"),
    true,
  );
  await assert.rejects(
    service.createWorktree(repository, root, "codex/isolated"),
    (error) => error instanceof GitServiceError && error.code === "invalid_ref",
  );

  await fs.writeFile(path.join(created.path, "dirty.txt"), "dirty\n", "utf8");
  await assert.rejects(
    service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    (error) => error instanceof GitServiceError && error.code === "dirty_worktree",
  );
  await fs.rm(path.join(created.path, "dirty.txt"));

  await fs.appendFile(path.join(repository, ".git", "info", "exclude"), "\nlocal-aiden.db\n");
  const ignoredData = path.join(created.path, "local-aiden.db");
  await fs.writeFile(ignoredData, "private local state\n", "utf8");
  await assert.rejects(
    service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    (error) =>
      error instanceof GitServiceError &&
      error.code === "dirty_worktree" &&
      /ignored file/u.test(error.message),
  );
  assert.equal(await fs.readFile(ignoredData, "utf8"), "private local state\n");
  await fs.rm(ignoredData);

  await git(created.path, ["switch", "--detach"]);
  assert.equal(
    await service.managedWorktreeUsable(
      repository,
      created.path,
      created.branch,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    false,
  );
  await assert.rejects(
    service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    (error) =>
      error instanceof GitServiceError &&
      /changed branches or became detached/u.test(error.message),
  );
  assert.equal((await fs.stat(created.path)).isDirectory(), true);
  assert.equal(
    (await service.worktrees(repository)).some(
      (worktree) => path.resolve(worktree.path) === path.resolve(created.path),
    ),
    true,
  );
  await git(created.path, ["switch", created.branch]);
  assert.equal(
    await service.managedWorktreeUsable(
      repository,
      created.path,
      created.branch,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    true,
  );

  const deleted = await service.deleteManagedWorktree(
    repository,
    created.path,
    created.branch,
    created.createdFromHead,
    undefined,
    created.worktreeGitDir,
    created.ownershipToken,
    created.worktreeDevice,
    created.worktreeInode,
  );
  assert.equal(deleted.branchDeleted, true);
  await assert.rejects(fs.access(created.path));
  assert.equal((await service.worktrees(repository)).length, 1);
});

test("GitService rollback preserves a replacement checkout at the original managed path", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const service = new GitService({ cacheTtlMs: 0 });
  const created = await service.createWorktree(repository, root, "codex/rollback-replacement");
  await fs.appendFile(
    path.join(repository, ".git", "info", "exclude"),
    "\nreplacement-sentinel\n",
    "utf8",
  );

  await git(repository, ["worktree", "remove", "--force", "--", created.path]);
  await git(repository, ["worktree", "add", "--", created.path, created.branch]);
  const replacementIdentity = await fs.lstat(created.path);
  assert.notEqual(replacementIdentity.ino, created.worktreeInode);
  const sentinel = path.join(created.path, "replacement-sentinel");
  await fs.writeFile(sentinel, "replacement data must survive\n", "utf8");
  assert.equal(await git(created.path, ["status", "--porcelain", "--untracked-files=all"]), "");

  await assert.rejects(
    service.rollbackWorktree(repository, created),
    (error) =>
      error instanceof GitServiceError &&
      error.code === "command_failed" &&
      /could not fully roll back/u.test(error.message),
  );

  assert.equal(await fs.readFile(sentinel, "utf8"), "replacement data must survive\n");
  assert.equal((await fs.stat(created.path)).isDirectory(), true);
  assert.equal(
    await git(repository, ["rev-parse", "--verify", `refs/heads/${created.branch}`]),
    created.createdFromHead,
  );
  assert.equal(
    (await service.worktrees(repository)).some(
      (worktree) => path.resolve(worktree.path) === path.resolve(created.path),
    ),
    true,
  );

  await git(repository, ["worktree", "remove", "--force", "--", created.path]);
  await git(repository, ["update-ref", "-d", `refs/heads/${created.branch}`]);
});

test("GitService preserves a managed branch advanced at the deletion boundary", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const creator = new GitService({ cacheTtlMs: 0 });
  const created = await creator.createWorktree(repository, root, "codex/delete-ref-race");
  const advancedHead = await commitWithParent(
    repository,
    created.createdFromHead,
    "External branch advance",
  );
  const wrapper = await writeRefAdvanceWrapper(root, {
    advancedHead,
    expectedHead: created.createdFromHead,
    refName: `refs/heads/${created.branch}`,
  });
  const racingService = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
    mutationTimeoutMs: 5_000,
    // The injected Node wrapper adds a process hop for every Git invocation.
    // Give this deterministic race fixture the same read budget as its rollback
    // counterpart rather than coupling it to the production default.
    readTimeoutMs: 10_000,
  });

  const deleted = await racingService.deleteManagedWorktree(
    repository,
    created.path,
    created.branch,
    created.createdFromHead,
    undefined,
    created.worktreeGitDir,
    created.ownershipToken,
    created.worktreeDevice,
    created.worktreeInode,
  );

  assert.equal(deleted.branchDeleted, false);
  assert.equal(
    await git(repository, ["rev-parse", "--verify", `refs/heads/${created.branch}`]),
    advancedHead,
  );
  await assert.rejects(fs.access(created.path));
  assert.equal((await racingService.worktrees(repository)).length, 1);
});

test("GitService preserves a managed worktree that moved away from its persisted path", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const service = new GitService({ cacheTtlMs: 0 });
  await git(repository, ["config", "worktree.useRelativePaths", "true"]);
  const created = await service.createWorktree(repository, root, "codex/moved");
  const movedPath = path.join(root, "moved-by-git");
  assert.equal(path.basename(path.dirname(created.worktreeGitDir)), "worktrees");

  await git(repository, ["worktree", "move", created.path, movedPath]);
  assert.equal(
    await service.managedWorktreeUsable(
      repository,
      created.path,
      created.branch,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    false,
  );
  await git(movedPath, ["switch", "--detach"]);
  await git(repository, ["worktree", "add", "--", created.path, created.branch]);
  await assert.rejects(
    service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    (error) =>
      error instanceof GitServiceError &&
      /moved or changed identity outside Aiden/u.test(error.message),
  );
  assert.equal((await fs.stat(movedPath)).isDirectory(), true);
  assert.equal((await fs.stat(created.path)).isDirectory(), true);
  assert.equal(
    await service.managedWorktreeRegistered(
      repository,
      created.path,
      created.branch,
      created.worktreeGitDir,
      created.ownershipToken,
    ),
    true,
  );
  const registered = await git(repository, ["worktree", "list", "--porcelain"]);
  assert.match(registered, /^detached$/mu);
  assert.equal(registered.match(/^worktree /gmu)?.length, 3);

  await git(repository, ["worktree", "remove", "--force", "--", created.path]);
  await git(repository, ["worktree", "remove", "--force", "--", movedPath]);
  assert.equal(
    await service.managedWorktreeRegistered(
      repository,
      created.path,
      created.branch,
      created.worktreeGitDir,
      created.ownershipToken,
    ),
    false,
  );
});

test("GitService refuses a replacement worktree when Git reuses the administrative path", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const service = new GitService({ cacheTtlMs: 0 });
  const created = await service.createWorktree(repository, root, "codex/replaced");

  await git(repository, ["worktree", "remove", "--force", "--", created.path]);
  await git(repository, ["worktree", "add", "--force", "--", created.path, created.branch]);
  const replacementGitDir = await fs.realpath(
    (await git(created.path, ["rev-parse", "--path-format=absolute", "--git-dir"])).trim(),
  );
  assert.equal(replacementGitDir, created.worktreeGitDir);
  await assert.rejects(fs.access(path.join(replacementGitDir, "aiden-owner")));
  assert.equal(
    await service.managedWorktreeUsable(
      repository,
      created.path,
      created.branch,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    false,
  );
  await assert.rejects(
    service.managedWorktreeRegistered(
      repository,
      created.path,
      created.branch,
      created.worktreeGitDir,
      created.ownershipToken,
    ),
    /remains registered, but Aiden ownership could not be verified/u,
  );

  await assert.rejects(
    service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    (error) =>
      error instanceof GitServiceError &&
      /no longer registered|ownership could not be verified/u.test(error.message),
  );
  assert.equal((await fs.stat(created.path)).isDirectory(), true);
  assert.equal(await git(created.path, ["branch", "--show-current"]), created.branch);
});

test("missing ownership markers preserve live worktree metadata and schedule admission", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const service = new GitService({ cacheTtlMs: 0 });
  const created = await service.createWorktree(repository, root, "codex/missing-owner");
  await fs.rm(path.join(created.worktreeGitDir, "aiden-owner"));

  await assert.rejects(
    service.managedWorktreeRegistered(
      repository,
      created.path,
      created.branch,
      created.worktreeGitDir,
      created.ownershipToken,
    ),
    /remains registered, but Aiden ownership could not be verified/u,
  );

  let workspaceRecordExists = true;
  let destructiveBoundaryCrossed = false;
  let schedulesResumed = 0;
  await assert.rejects(
    withWorkspaceScheduleRestoration(
      {
        restoreOnExit: true,
        resume: async () => {
          schedulesResumed += 1;
        },
        onResumeError: () => undefined,
      },
      async ({ keepPaused }) =>
        removeManagedWorkspace({
          deleteWorktree: () =>
            service.deleteManagedWorktree(
              repository,
              created.path,
              created.branch,
              created.createdFromHead,
              undefined,
              created.worktreeGitDir,
              created.ownershipToken,
              created.worktreeDevice,
              created.worktreeInode,
            ),
          destructiveMutationAttempted: (error) =>
            error instanceof GitManagedWorktreeDeleteError
              ? error.destructiveMutationAttempted
              : undefined,
          workspacePathExists: async () => true,
          worktreeRegistered: () =>
            service.managedWorktreeRegistered(
              repository,
              created.path,
              created.branch,
              created.worktreeGitDir,
              created.ownershipToken,
            ),
          onDestructiveBoundary: () => {
            destructiveBoundaryCrossed = true;
            keepPaused();
          },
          removeWorkspaceRecord: async () => {
            workspaceRecordExists = false;
          },
        }),
    ),
    /managed worktree is no longer registered/u,
  );

  assert.equal(workspaceRecordExists, true);
  assert.equal(destructiveBoundaryCrossed, false);
  assert.equal(schedulesResumed, 1);
  assert.equal((await fs.stat(created.path)).isDirectory(), true);
  await git(repository, ["show-ref", "--verify", `refs/heads/${created.branch}`]);
  await fs.writeFile(path.join(created.worktreeGitDir, "aiden-owner"), "corrupt-owner\n", "utf8");
  await assert.rejects(
    service.managedWorktreeRegistered(
      repository,
      created.path,
      created.branch,
      created.worktreeGitDir,
      created.ownershipToken,
    ),
    /ownership could not be verified/u,
  );
  await assert.rejects(
    service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    (error) =>
      error instanceof GitManagedWorktreeDeleteError &&
      error.destructiveMutationAttempted === false,
  );
  await git(repository, ["worktree", "remove", "--force", "--", created.path]);
  await git(repository, ["update-ref", "-d", `refs/heads/${created.branch}`]);
});

test("GitService rejects an unrelated checkout replacement at a stale registered path", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const service = new GitService({ cacheTtlMs: 0 });
  const created = await service.createWorktree(repository, root, "codex/stale-path");
  const moved = `${created.path}-moved`;

  // Simulate an out-of-band filesystem move: Git still records the original
  // path and the administrative marker/backlink still exist. Even copying the
  // checkout-side .git pointer and clean tracked files into a replacement
  // directory must not transfer Aiden's capability.
  await fs.rename(created.path, moved);
  await fs.mkdir(created.path);
  await fs.copyFile(path.join(moved, ".git"), path.join(created.path, ".git"));
  await fs.copyFile(path.join(moved, "README.md"), path.join(created.path, "README.md"));

  assert.equal(
    await service.managedWorktreeUsable(
      repository,
      created.path,
      created.branch,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    false,
  );
  await assert.rejects(
    service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    (error) =>
      error instanceof GitServiceError &&
      /moved or changed identity outside Aiden/u.test(error.message),
  );
  assert.equal((await fs.stat(created.path)).isDirectory(), true);
  assert.equal(await fs.readFile(path.join(created.path, "README.md"), "utf8"), "initial\n");
  assert.equal((await fs.stat(moved)).isDirectory(), true);
  assert.equal((await fs.stat(path.join(moved, ".git"))).isFile(), true);
});

test("GitService preserves a replacement swapped in after the captured checkout status", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const creator = new GitService({ cacheTtlMs: 0 });
  await fs.writeFile(path.join(repository, ".gitignore"), "replacement-sentinel\n", "utf8");
  await git(repository, ["add", ".gitignore"]);
  await git(repository, ["commit", "-m", "Ignore replacement sentinel"]);
  const created = await creator.createWorktree(repository, root, "codex/captured-replacement");
  const movedRecord = path.join(root, "captured-checkout-moved.txt");
  const wrapper = await writeCapturedCheckoutReplacementWrapper(root, movedRecord);
  const racingService = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });

  await assert.rejects(
    racingService.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    (error) =>
      error instanceof GitManagedWorktreeDeleteError &&
      error.destructiveMutationAttempted === true &&
      /changed identity at the deletion boundary/u.test(error.message),
  );

  const moved = await fs.readFile(movedRecord, "utf8");
  assert.equal(
    await fs.readFile(path.join(created.path, "replacement-sentinel"), "utf8"),
    "replacement must survive\n",
  );
  assert.equal((await fs.stat(created.path)).isDirectory(), true);
  assert.equal((await fs.stat(moved)).isDirectory(), true);
  assert.equal((await fs.stat(path.join(moved, ".git"))).isFile(), true);
  await git(repository, ["show-ref", "--verify", `refs/heads/${created.branch}`]);

  await fs.rm(created.path, { recursive: true });
  await fs.rename(moved, created.path);
  await git(repository, ["worktree", "remove", "--force", "--", created.path]);
  await git(repository, ["update-ref", "-d", `refs/heads/${created.branch}`]);
});

test("descriptor-bound cleanup preserves a quarantine replacement and requires review", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  let movedCheckout: string | undefined;
  let removalCalls = 0;
  const service = new GitService({
    cacheTtlMs: 0,
    worktreeDirectoryRemover: async (identity) => {
      removalCalls += 1;
      movedCheckout = `${identity.path}-moved`;
      await fs.rename(identity.path, movedCheckout);
      await fs.mkdir(identity.path);
      await fs.writeFile(path.join(identity.path, "replacement-sentinel"), "must survive\n");
      throw new ManagedWorktreeRemoverError("identity_changed");
    },
  });
  const created = await service.createWorktree(repository, root, "codex/remover-swap");
  const journal = path.join(
    path.dirname(created.path),
    `.aiden-removing-${created.ownershipToken}.json`,
  );

  await assert.rejects(
    service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    (error) =>
      error instanceof GitManagedWorktreeDeleteError &&
      error.destructiveMutationAttempted === true &&
      /preserved for review/u.test(error.message),
  );

  assert.ok(movedCheckout);
  assert.equal((await fs.stat(movedCheckout)).isDirectory(), true);
  assert.equal(
    await fs.readFile(
      path.join(
        path.dirname(created.path),
        `.aiden-removing-${created.ownershipToken}`,
        "replacement-sentinel",
      ),
      "utf8",
    ),
    "must survive\n",
  );
  assert.equal(JSON.parse(await fs.readFile(journal, "utf8")).phase, "needs_review");
  await assert.rejects(
    service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    (error) =>
      error instanceof GitManagedWorktreeDeleteError &&
      error.destructiveMutationAttempted === true &&
      /preserved for review/u.test(error.message),
  );
  assert.equal(removalCalls, 1);
});

test("native scan authorization preserves an ignored file created before deletion continues", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  await fs.mkdir(path.join(repository, "cache"));
  await fs.writeFile(path.join(repository, "cache", ".keep"), "tracked\n", "utf8");
  await git(repository, ["add", "cache/.keep"]);
  await git(repository, ["commit", "-m", "Add tracked cache directory"]);
  let authorizationCalls = 0;
  const service = new GitService({
    cacheTtlMs: 0,
    worktreeDirectoryRemover: async (identity) => {
      authorizationCalls += 1;
      assert.ok(identity.authorize);
      await fs.writeFile(
        path.join(identity.path, "cache", "late-local.db"),
        "must survive\n",
        "utf8",
      );
      await identity.authorize(identity.path, "a".repeat(64));
    },
  });
  const created = await service.createWorktree(repository, root, "codex/scan-authorization");
  await fs.appendFile(path.join(repository, ".git", "info", "exclude"), "\ncache/late-local.db\n");
  const quarantine = path.join(
    path.dirname(created.path),
    `.aiden-removing-${created.ownershipToken}`,
  );
  const journal = `${quarantine}.json`;

  await assert.rejects(
    service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    (error) =>
      error instanceof GitManagedWorktreeDeleteError &&
      error.destructiveMutationAttempted === true &&
      /changed after its deletion scan/u.test(error.message),
  );

  assert.equal(authorizationCalls, 1);
  assert.equal(
    await fs.readFile(path.join(quarantine, "cache", "late-local.db"), "utf8"),
    "must survive\n",
  );
  assert.equal(JSON.parse(await fs.readFile(journal, "utf8")).phase, "needs_review");
});

test("isolated native authorization checks the captured root instead of a clean pathname replacement", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  let scannedPath: string | undefined;
  const service = new GitService({
    cacheTtlMs: 0,
    worktreeDirectoryRemover: async (identity) => {
      if (!identity.authorize) {
        await removeManagedWorktreeDirectory(identity);
        return;
      }
      await fs.writeFile(path.join(identity.path, "late-local.db"), "must survive\n", "utf8");
      await removeManagedWorktreeDirectory({
        ...identity,
        authorize: async (capturedPath) => {
          scannedPath = capturedPath;
          await fs.mkdir(identity.path);
          await fs.writeFile(
            path.join(identity.path, "replacement-sentinel"),
            "decoy must survive\n",
            "utf8",
          );
          await identity.authorize!(capturedPath, "a".repeat(64));
        },
      });
    },
  });
  const created = await service.createWorktree(repository, root, "codex/root-bound-authorization");
  await fs.appendFile(path.join(repository, ".git", "info", "exclude"), "\nlate-local.db\n");
  const quarantine = path.join(
    path.dirname(created.path),
    `.aiden-removing-${created.ownershipToken}`,
  );
  const authorization = path.join(
    path.dirname(created.path),
    `.aiden-authorizing-${created.ownershipToken}`,
  );
  const journal = `${quarantine}.json`;

  await assert.rejects(
    service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    (error) =>
      error instanceof GitManagedWorktreeDeleteError &&
      error.destructiveMutationAttempted === true &&
      /changed after its deletion scan/u.test(error.message),
  );

  assert.equal(scannedPath, authorization);
  assert.equal(
    await fs.readFile(path.join(authorization, "late-local.db"), "utf8"),
    "must survive\n",
  );
  assert.equal(
    await fs.readFile(path.join(quarantine, "replacement-sentinel"), "utf8"),
    "decoy must survive\n",
  );
  assert.equal(JSON.parse(await fs.readFile(journal, "utf8")).phase, "needs_review");
});

test("a helper cleanup failure keeps workspace metadata and schedules blocked", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const service = new GitService({
    cacheTtlMs: 0,
    worktreeDirectoryRemover: async () => {
      throw new ManagedWorktreeRemoverError("io_failed");
    },
  });
  const created = await service.createWorktree(repository, root, "codex/remover-failure");
  let boundary = false;
  let metadataRemoved = false;

  await assert.rejects(
    removeManagedWorkspace({
      deleteWorktree: () =>
        service.deleteManagedWorktree(
          repository,
          created.path,
          created.branch,
          created.createdFromHead,
          undefined,
          created.worktreeGitDir,
          created.ownershipToken,
          created.worktreeDevice,
          created.worktreeInode,
        ),
      destructiveMutationAttempted: (error) =>
        error instanceof GitManagedWorktreeDeleteError
          ? error.destructiveMutationAttempted
          : undefined,
      workspacePathExists: async () => false,
      worktreeRegistered: async () => false,
      onDestructiveBoundary: () => {
        boundary = true;
      },
      removeWorkspaceRecord: async () => {
        metadataRemoved = true;
      },
    }),
    /safely remove/u,
  );
  assert.equal(boundary, true);
  assert.equal(metadataRemoved, false);
  const journal = path.join(
    path.dirname(created.path),
    `.aiden-removing-${created.ownershipToken}.json`,
  );
  const pendingJournal = JSON.parse(await fs.readFile(journal, "utf8")) as {
    checkoutManifestDigest: string | null;
    phase: string;
  };
  assert.equal(pendingJournal.phase, "checkout_cleanup_started");
  assert.equal(pendingJournal.checkoutManifestDigest, null);
});

test("GitService never passes the verified checkout pathname to git worktree remove", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const creator = new GitService({ cacheTtlMs: 0 });
  const created = await creator.createWorktree(repository, root, "codex/no-path-delete");
  const invocationRecord = path.join(root, "worktree-remove-invocation.json");
  const wrapper = await writeWorktreeRemoveObserver(root, invocationRecord);
  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });

  const deleted = await service.deleteManagedWorktree(
    repository,
    created.path,
    created.branch,
    created.createdFromHead,
    undefined,
    created.worktreeGitDir,
    created.ownershipToken,
    created.worktreeDevice,
    created.worktreeInode,
  );

  assert.equal(deleted.branchDeleted, true);
  await assert.rejects(fs.access(invocationRecord));
  await assert.rejects(fs.access(created.path));
  assert.equal((await service.worktrees(repository)).length, 1);
});

test("GitService resumes managed deletion from each quarantined midpoint", async (t) => {
  for (const stage of [
    "journal",
    "checkout",
    "admin",
    "checkout-cleanup-started",
    "checkout-authorizing",
    "checkout-removed",
    "admin-cleanup-started",
    "admin-authorizing",
    "admin-removed",
  ] as const) {
    const repository = await createRepository(t);
    const root = await temporaryDirectory(t);
    const service = new GitService({ cacheTtlMs: 0 });
    const created = await service.createWorktree(repository, root, `codex/recover-${stage}`);
    const checkoutQuarantine = path.join(
      path.dirname(created.path),
      `.aiden-removing-${created.ownershipToken}`,
    );
    const adminQuarantine = path.join(
      path.dirname(created.worktreeGitDir),
      `.aiden-removing-${created.ownershipToken}`,
    );
    const checkoutAuthorization = path.join(
      path.dirname(created.path),
      `.aiden-authorizing-${created.ownershipToken}`,
    );
    const adminAuthorization = path.join(
      path.dirname(created.worktreeGitDir),
      `.aiden-authorizing-${created.ownershipToken}`,
    );
    const journal = await persistRemovalJournal(
      created,
      stage === "checkout-cleanup-started" ||
        stage === "checkout-authorizing" ||
        stage === "checkout-removed"
        ? "checkout_cleanup_started"
        : stage === "admin-cleanup-started" ||
            stage === "admin-authorizing" ||
            stage === "admin-removed"
          ? "admin_cleanup_started"
          : "prepared",
    );
    if (stage !== "journal") {
      await fs.rename(created.path, checkoutQuarantine);
    }
    if (
      stage === "admin" ||
      stage === "checkout-cleanup-started" ||
      stage === "checkout-authorizing" ||
      stage === "checkout-removed" ||
      stage === "admin-cleanup-started" ||
      stage === "admin-authorizing" ||
      stage === "admin-removed"
    ) {
      await fs.rename(created.worktreeGitDir, adminQuarantine);
    }
    if (
      stage === "checkout-removed" ||
      stage === "admin-cleanup-started" ||
      stage === "admin-authorizing" ||
      stage === "admin-removed"
    ) {
      await fs.rm(checkoutQuarantine, { recursive: true });
    }
    if (stage === "admin-removed") {
      await fs.rm(adminQuarantine, { recursive: true });
    }
    if (stage === "checkout-authorizing") {
      await fs.rename(checkoutQuarantine, checkoutAuthorization);
    }
    if (stage === "admin-authorizing") {
      await fs.rename(adminQuarantine, adminAuthorization);
    }

    const deleted = await service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    );

    assert.equal(deleted.branchDeleted, true, stage);
    await assert.rejects(fs.access(created.path));
    await assert.rejects(fs.access(checkoutQuarantine));
    await assert.rejects(fs.access(checkoutAuthorization));
    await assert.rejects(fs.access(adminQuarantine));
    await assert.rejects(fs.access(adminAuthorization));
    await assert.rejects(fs.access(journal));
    assert.equal((await service.worktrees(repository)).length, 1, stage);
  }
});

test("startup reconciliation resumes a real helper killed after its first tracked unlink", async (t) => {
  if (process.platform !== "darwin") return;
  await execFileAsync(process.execPath, ["scripts/build-worktree-remover.mjs", "--test"], {
    cwd: process.cwd(),
    env: { PATH: "/usr/bin:/bin:/usr/sbin:/sbin", LANG: "C", LC_ALL: "C" },
  });
  const repository = await createRepository(t);
  await fs.writeFile(path.join(repository, "a-crash-recovery.txt"), "first\n", "utf8");
  await fs.writeFile(path.join(repository, "z-crash-recovery.txt"), "second\n", "utf8");
  await git(repository, ["add", "a-crash-recovery.txt", "z-crash-recovery.txt"]);
  await git(repository, ["commit", "-m", "Add crash recovery fixtures"]);
  const root = await temporaryDirectory(t);
  const marker = path.join(root, "helper-paused-after-first-tracked-unlink");
  const testBinary = path.join(process.cwd(), "build", "native", "aiden-worktree-remover-test");
  const interruptedService = new GitService({
    cacheTtlMs: 0,
    worktreeDirectoryRemover: (identity) => {
      void removeManagedWorktreeDirectory(identity, testBinary, {
        pauseAfterUnlinkName: "a-crash-recovery.txt",
        pauseAfterUnlinkPath: marker,
      }).catch(() => undefined);
      return new Promise<void>(() => undefined);
    },
  });
  const created = await interruptedService.createWorktree(
    repository,
    root,
    "codex/partial-native-cleanup-recovery",
  );
  const journalPath = path.join(
    path.dirname(created.path),
    `.aiden-removing-${created.ownershipToken}.json`,
  );
  const checkoutAuthorization = path.join(
    path.dirname(created.path),
    `.aiden-authorizing-${created.ownershipToken}`,
  );
  let schedulesBlocked = true;
  void interruptedService
    .deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
      true,
    )
    .catch(() => undefined);

  await waitForFile(marker);
  const helperPid = Number.parseInt(await fs.readFile(marker, "utf8"), 10);
  assert.ok(Number.isSafeInteger(helperPid) && helperPid > 0);
  process.kill(helperPid, "SIGKILL");
  await assert.rejects(fs.access(path.join(checkoutAuthorization, "a-crash-recovery.txt")));
  assert.equal(
    await fs.readFile(path.join(checkoutAuthorization, "z-crash-recovery.txt"), "utf8"),
    "second\n",
  );
  const interruptedJournal = JSON.parse(await fs.readFile(journalPath, "utf8")) as {
    phase: string;
    checkoutManifestDigest: string | null;
  };
  assert.equal(interruptedJournal.phase, "checkout_cleanup_started");
  assert.match(interruptedJournal.checkoutManifestDigest!, /^[0-9a-f]{64}$/u);

  const recoveryService = new GitService({ cacheTtlMs: 0 });
  let records: Workspace[] = [
    {
      id: "partial-cleanup",
      name: "Partial cleanup",
      folderPath: created.path,
      permission: "full",
      createdAt: 1,
      updatedAt: 1,
      managedWorktree: {
        repositoryPath: created.repositoryPath,
        worktreePath: created.path,
        branch: created.branch,
        createdFromHead: created.createdFromHead,
        worktreeGitDir: created.worktreeGitDir,
        ownershipToken: created.ownershipToken,
        worktreeDevice: created.worktreeDevice,
        worktreeInode: created.worktreeInode,
      },
    },
  ];
  const recoveryOrder: string[] = [];
  await reconcilePendingManagedWorktreeDeletions({
    listWorkspaces: async () => structuredClone(records),
    deletionPending: async () =>
      recoveryService.managedWorktreeDeletionPending(
        created.path,
        created.worktreeGitDir,
        created.ownershipToken,
      ),
    blockWorkspace: async () => {
      schedulesBlocked = true;
      recoveryOrder.push("blocked");
    },
    deleteWorktree: async () => {
      assert.equal(schedulesBlocked, true);
      recoveryOrder.push("filesystem");
      await recoveryService.deleteManagedWorktree(
        repository,
        created.path,
        created.branch,
        created.createdFromHead,
        undefined,
        created.worktreeGitDir,
        created.ownershipToken,
        created.worktreeDevice,
        created.worktreeInode,
        true,
      );
    },
    removeWorkspaceRecord: async () => {
      assert.equal(schedulesBlocked, true);
      recoveryOrder.push("metadata");
      records = [];
    },
    finalizeDeletion: async () => {
      assert.equal(schedulesBlocked, true);
      recoveryOrder.push("journal");
      await recoveryService.finalizeManagedWorktreeDeletion(
        created.path,
        created.worktreeGitDir,
        created.ownershipToken,
      );
    },
    finalizeOrphanedDeletions: async (referencedOwnershipTokens) => {
      await recoveryService.finalizeOrphanedManagedWorktreeDeletionJournals(
        root,
        referencedOwnershipTokens,
      );
    },
    onError: (_workspaceId, error) => {
      throw error;
    },
  });

  assert.deepEqual(recoveryOrder, ["blocked", "filesystem", "metadata", "journal"]);
  assert.equal(schedulesBlocked, true);
  assert.deepEqual(records, []);
  await assert.rejects(fs.access(created.path));
  await assert.rejects(fs.access(checkoutAuthorization));
  await assert.rejects(fs.access(journalPath));
  assert.equal((await recoveryService.worktrees(repository)).length, 1);
});

test("an operational helper failure before manifest cleanup remains retryable", async (t) => {
  if (process.platform !== "darwin") return;
  await execFileAsync(process.execPath, ["scripts/build-worktree-remover.mjs", "--test"], {
    cwd: process.cwd(),
    env: { PATH: "/usr/bin:/bin:/usr/sbin:/sbin", LANG: "C", LC_ALL: "C" },
  });
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const testBinary = path.join(process.cwd(), "build", "native", "aiden-worktree-remover-test");
  const interruptedService = new GitService({
    cacheTtlMs: 0,
    worktreeDirectoryRemover: (identity) =>
      removeManagedWorktreeDirectory(identity, testBinary, {
        failBeforeManifestUnlink: true,
      }),
  });
  const created = await interruptedService.createWorktree(
    repository,
    root,
    "codex/manifest-finalization-retry",
  );
  const journalPath = path.join(
    path.dirname(created.path),
    `.aiden-removing-${created.ownershipToken}.json`,
  );
  const manifestPath = path.join(
    path.dirname(created.path),
    `.aiden-removal-manifest-${created.ownershipToken}`,
  );

  await assert.rejects(
    interruptedService.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
      true,
    ),
    (error) =>
      error instanceof GitManagedWorktreeDeleteError &&
      error.destructiveMutationAttempted === true &&
      /safely remove/u.test(error.message),
  );
  const pendingJournal = JSON.parse(await fs.readFile(journalPath, "utf8")) as {
    checkoutManifestDigest: string | null;
    phase: string;
  };
  assert.equal(pendingJournal.phase, "checkout_cleanup_started");
  assert.match(pendingJournal.checkoutManifestDigest!, /^[0-9a-f]{64}$/u);
  assert.equal((await fs.lstat(manifestPath)).isFile(), true);

  const recoveryService = new GitService({ cacheTtlMs: 0 });
  const deleted = await recoveryService.deleteManagedWorktree(
    repository,
    created.path,
    created.branch,
    created.createdFromHead,
    undefined,
    created.worktreeGitDir,
    created.ownershipToken,
    created.worktreeDevice,
    created.worktreeInode,
    true,
  );
  assert.equal(deleted.branchDeleted, true);
  await assert.rejects(fs.access(manifestPath));
  assert.equal(JSON.parse(await fs.readFile(journalPath, "utf8")).phase, "filesystem_complete");
  await recoveryService.finalizeManagedWorktreeDeletion(
    created.path,
    created.worktreeGitDir,
    created.ownershipToken,
  );
  await assert.rejects(fs.access(journalPath));
});

test("bound recovery manifest mutations require review for missing checkout and admin roots", async (t) => {
  for (const target of ["checkout", "admin"] as const) {
    const expectedDigest = "a".repeat(64);
    const value = await prepareMissingRemovalRoot(t, target, expectedDigest, "manifest-mutation");
    await fs.writeFile(value.manifestPath, "different manifest bytes\n", {
      encoding: "utf8",
      mode: 0o600,
    });
    const service = new GitService({ cacheTtlMs: 0 });

    await assert.rejects(
      service.deleteManagedWorktree(
        value.repository,
        value.created.path,
        value.created.branch,
        value.created.createdFromHead,
        undefined,
        value.created.worktreeGitDir,
        value.created.ownershipToken,
        value.created.worktreeDevice,
        value.created.worktreeInode,
        true,
      ),
      (error) =>
        error instanceof GitManagedWorktreeDeleteError &&
        /changed during deletion/u.test(error.message),
      target,
    );

    const journal = JSON.parse(await fs.readFile(value.journalPath, "utf8")) as {
      phase: string;
    };
    assert.equal(journal.phase, "needs_review", target);
    assert.equal(await fs.readFile(value.manifestPath, "utf8"), "different manifest bytes\n");
  }
});

test("bound recovery manifest IO failures retain resumable checkout and admin phases", async (t) => {
  for (const target of ["checkout", "admin"] as const) {
    const expectedDigest = "b".repeat(64);
    const value = await prepareMissingRemovalRoot(t, target, expectedDigest, "manifest-io");
    const finalized: string[] = [];
    const service = new GitService({
      cacheTtlMs: 0,
      worktreeRemovalManifestFinalizer: async (targetPath, digest) => {
        finalized.push(`${targetPath}:${digest}`);
        throw new ManagedWorktreeRemoverError("io_failed");
      },
    });

    await assert.rejects(
      service.deleteManagedWorktree(
        value.repository,
        value.created.path,
        value.created.branch,
        value.created.createdFromHead,
        undefined,
        value.created.worktreeGitDir,
        value.created.ownershipToken,
        value.created.worktreeDevice,
        value.created.worktreeInode,
        true,
      ),
      (error) =>
        error instanceof GitManagedWorktreeDeleteError && /safely remove/u.test(error.message),
      target,
    );

    assert.deepEqual(finalized, [`${value.targetPath}:${expectedDigest}`], target);
    const journal = JSON.parse(await fs.readFile(value.journalPath, "utf8")) as {
      adminManifestDigest: string | null;
      checkoutManifestDigest: string | null;
      phase: string;
    };
    assert.equal(
      journal.phase,
      target === "checkout" ? "checkout_cleanup_started" : "admin_cleanup_started",
      target,
    );
    assert.equal(
      target === "checkout" ? journal.checkoutManifestDigest : journal.adminManifestDigest,
      expectedDigest,
      target,
    );
  }
});

test("unjournaled recovery sidecars are preserved for review after checkout and admin roots vanish", async (t) => {
  for (const target of ["checkout", "admin"] as const) {
    const value = await prepareMissingRemovalRoot(t, target, null, "stale-sidecar");
    const staleContents = `unbound ${target} manifest\n`;
    await fs.writeFile(value.manifestPath, staleContents, {
      encoding: "utf8",
      mode: 0o600,
    });
    const service = new GitService({ cacheTtlMs: 0 });

    await assert.rejects(
      service.deleteManagedWorktree(
        value.repository,
        value.created.path,
        value.created.branch,
        value.created.createdFromHead,
        undefined,
        value.created.worktreeGitDir,
        value.created.ownershipToken,
        value.created.worktreeDevice,
        value.created.worktreeInode,
        true,
      ),
      (error) =>
        error instanceof GitManagedWorktreeDeleteError &&
        /unjournaled managed worktree removal manifest/u.test(error.message),
      target,
    );

    const journal = JSON.parse(await fs.readFile(value.journalPath, "utf8")) as {
      adminManifestDigest: string | null;
      checkoutManifestDigest: string | null;
      phase: string;
    };
    assert.equal(journal.phase, "needs_review", target);
    assert.equal(journal.adminManifestDigest, null, target);
    assert.equal(journal.checkoutManifestDigest, null, target);
    assert.equal(await fs.readFile(value.manifestPath, "utf8"), staleContents, target);
  }
});

test("recovery never rebinds an unjournaled helper manifest after preflight", async (t) => {
  if (process.platform !== "darwin") return;
  await execFileAsync(process.execPath, ["scripts/build-worktree-remover.mjs", "--test"], {
    cwd: process.cwd(),
    env: { PATH: "/usr/bin:/bin:/usr/sbin:/sbin", LANG: "C", LC_ALL: "C" },
  });
  const repository = await createRepository(t);
  await fs.writeFile(path.join(repository, ".gitignore"), "late-local.db\n", "utf8");
  await git(repository, ["add", ".gitignore"]);
  await git(repository, ["commit", "-m", "Ignore local recovery fixture"]);
  const root = await temporaryDirectory(t);
  const marker = path.join(root, "helper-paused-before-manifest-authorization");
  const testBinary = path.join(process.cwd(), "build", "native", "aiden-worktree-remover-test");
  const interruptedService = new GitService({
    cacheTtlMs: 0,
    worktreeDirectoryRemover: (identity) => {
      void removeManagedWorktreeDirectory(identity, testBinary, {
        pauseAfterScanPath: marker,
      }).catch(() => undefined);
      return new Promise<void>(() => undefined);
    },
  });
  const created = await interruptedService.createWorktree(
    repository,
    root,
    "codex/unbound-manifest-recovery",
  );
  const journalPath = path.join(
    path.dirname(created.path),
    `.aiden-removing-${created.ownershipToken}.json`,
  );
  const authorizationPath = path.join(
    path.dirname(created.path),
    `.aiden-authorizing-${created.ownershipToken}`,
  );
  const quarantinePath = path.join(
    path.dirname(created.path),
    `.aiden-removing-${created.ownershipToken}`,
  );
  const manifestPath = path.join(
    path.dirname(created.path),
    `.aiden-removal-manifest-${created.ownershipToken}`,
  );
  void interruptedService
    .deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
      true,
    )
    .catch(() => undefined);

  await waitForFile(marker);
  const helperPid = Number.parseInt(await fs.readFile(marker, "utf8"), 10);
  assert.ok(Number.isSafeInteger(helperPid) && helperPid > 0);
  process.kill(helperPid, "SIGKILL");
  const preAuthorizationJournal = JSON.parse(await fs.readFile(journalPath, "utf8")) as {
    checkoutManifestDigest: string | null;
    phase: string;
  };
  assert.equal(preAuthorizationJournal.phase, "checkout_cleanup_started");
  assert.equal(preAuthorizationJournal.checkoutManifestDigest, null);
  assert.equal((await fs.lstat(manifestPath)).isFile(), true);

  let injected = false;
  const recoveryService = new GitService({
    cacheTtlMs: 0,
    worktreeDirectoryRemover: async (identity) => {
      if (!identity.authorize) {
        await removeManagedWorktreeDirectory(identity, testBinary);
        return;
      }
      assert.equal(identity.authorizedManifestDigest, undefined);
      injected = true;
      await fs.writeFile(manifestPath, "attacker-controlled stale manifest\n", {
        encoding: "utf8",
        mode: 0o600,
      });
      await fs.writeFile(path.join(identity.path, "late-local.db"), "must survive\n", "utf8");
      await removeManagedWorktreeDirectory(identity, testBinary);
    },
  });

  await assert.rejects(
    recoveryService.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
      true,
    ),
    (error) =>
      error instanceof GitManagedWorktreeDeleteError &&
      error.destructiveMutationAttempted === true &&
      /changed after its deletion scan/u.test(error.message),
  );

  assert.equal(injected, true);
  const preservedRoot = (await fs.stat(quarantinePath).catch(() => undefined))
    ? quarantinePath
    : authorizationPath;
  assert.equal(
    await fs.readFile(path.join(preservedRoot, "late-local.db"), "utf8"),
    "must survive\n",
  );
  const failedJournal = JSON.parse(await fs.readFile(journalPath, "utf8")) as {
    checkoutManifestDigest: string | null;
    phase: string;
  };
  assert.equal(failedJournal.phase, "needs_review");
  assert.equal(failedJournal.checkoutManifestDigest, null);
});

test("startup-style retry never absorbs a late file after cleanup started", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  let removalCalls = 0;
  const service = new GitService({
    cacheTtlMs: 0,
    worktreeDirectoryRemover: async () => {
      removalCalls += 1;
    },
  });
  const created = await service.createWorktree(repository, root, "codex/started-review");
  const checkoutQuarantine = path.join(
    path.dirname(created.path),
    `.aiden-removing-${created.ownershipToken}`,
  );
  const adminQuarantine = path.join(
    path.dirname(created.worktreeGitDir),
    `.aiden-removing-${created.ownershipToken}`,
  );
  const journal = await persistRemovalJournal(created, "checkout_cleanup_started");
  await fs.rename(created.path, checkoutQuarantine);
  await fs.rename(created.worktreeGitDir, adminQuarantine);
  const late = path.join(checkoutQuarantine, "late-user-file");
  await fs.writeFile(late, "must survive\n");

  await assert.rejects(
    service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
      undefined,
      created.worktreeGitDir,
      created.ownershipToken,
      created.worktreeDevice,
      created.worktreeInode,
    ),
    (error) =>
      error instanceof GitManagedWorktreeDeleteError &&
      error.destructiveMutationAttempted === true &&
      /preserved/u.test(error.message),
  );

  assert.equal(removalCalls, 0);
  assert.equal(await fs.readFile(late, "utf8"), "must survive\n");
  assert.equal(JSON.parse(await fs.readFile(journal, "utf8")).phase, "needs_review");
});

test("GitService quarantines and deletes worktrees with relative administrative links", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const service = new GitService({ cacheTtlMs: 0 });
  await git(repository, ["config", "worktree.useRelativePaths", "true"]);
  const created = await service.createWorktree(repository, root, "codex/relative-delete");

  const deleted = await service.deleteManagedWorktree(
    repository,
    created.path,
    created.branch,
    created.createdFromHead,
    undefined,
    created.worktreeGitDir,
    created.ownershipToken,
    created.worktreeDevice,
    created.worktreeInode,
  );

  assert.equal(deleted.branchDeleted, true);
  await assert.rejects(fs.access(created.path));
  assert.equal((await service.worktrees(repository)).length, 1);
});

test("GitService retains the deletion journal until workspace metadata cleanup finalizes", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const service = new GitService({ cacheTtlMs: 0 });
  const created = await service.createWorktree(repository, root, "codex/journal-barrier");
  const journal = path.join(
    path.dirname(created.path),
    `.aiden-removing-${created.ownershipToken}.json`,
  );

  await service.deleteManagedWorktree(
    repository,
    created.path,
    created.branch,
    created.createdFromHead,
    undefined,
    created.worktreeGitDir,
    created.ownershipToken,
    created.worktreeDevice,
    created.worktreeInode,
    true,
  );

  const stat = await fs.stat(journal);
  assert.equal(stat.isFile(), true);
  assert.equal(stat.mode & 0o077, 0);
  await service.finalizeManagedWorktreeDeletion(
    created.path,
    created.worktreeGitDir,
    created.ownershipToken,
  );
  await assert.rejects(fs.access(journal));
});

test("GitService discovers and finalizes a deletion journal orphaned after metadata removal", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const service = new GitService({ cacheTtlMs: 0 });
  const created = await service.createWorktree(repository, root, "codex/orphaned-journal");
  const journal = path.join(
    path.dirname(created.path),
    `.aiden-removing-${created.ownershipToken}.json`,
  );

  await service.deleteManagedWorktree(
    repository,
    created.path,
    created.branch,
    created.createdFromHead,
    undefined,
    created.worktreeGitDir,
    created.ownershipToken,
    created.worktreeDevice,
    created.worktreeInode,
    true,
  );

  assert.equal(
    await service.finalizeOrphanedManagedWorktreeDeletionJournals(
      root,
      new Set([created.ownershipToken]),
    ),
    0,
  );
  assert.equal((await fs.stat(journal)).isFile(), true);
  assert.equal(await service.finalizeOrphanedManagedWorktreeDeletionJournals(root), 1);
  await assert.rejects(fs.access(journal));
});

test("GitService preserves an orphan journal while any owned deletion path remains", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const service = new GitService({ cacheTtlMs: 0 });
  const created = await service.createWorktree(repository, root, "codex/incomplete-orphan");
  const journal = await persistRemovalJournal(created);

  assert.equal(await service.finalizeOrphanedManagedWorktreeDeletionJournals(root), 0);
  assert.equal((await fs.stat(journal)).isFile(), true);

  await fs.rm(journal);
  await git(repository, ["worktree", "remove", "--force", "--", created.path]);
  await git(repository, ["update-ref", "-d", `refs/heads/${created.branch}`]);
});

test("GitService fails closed for legacy managed worktrees without an ownership marker", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const service = new GitService({ cacheTtlMs: 0 });
  const created = await service.createWorktree(repository, root, "codex/legacy");
  assert.equal(
    await service.managedWorktreeUsable(repository, created.path, created.branch),
    false,
  );

  await assert.rejects(
    service.deleteManagedWorktree(
      repository,
      created.path,
      created.branch,
      created.createdFromHead,
    ),
    (error) =>
      error instanceof GitServiceError &&
      /no verifiable Aiden ownership marker/u.test(error.message),
  );
  assert.equal((await fs.stat(created.path)).isDirectory(), true);
});

test("GitService bounds subprocess time and output", async (t) => {
  const root = await temporaryDirectory(t);
  const slowGit = path.join(root, "slow-git");
  const childPidFile = path.join(root, "child.pid");
  await fs.writeFile(slowGit, `#!/bin/sh\nsleep 30 &\necho $! > '${childPidFile}'\nwait\n`, {
    encoding: "utf8",
    mode: 0o700,
  });
  const slowService = new GitService({
    gitBinary: slowGit,
    readTimeoutMs: 250,
  });
  await assert.rejects(
    slowService.info(root),
    (error) => error instanceof GitServiceError && error.code === "timeout",
  );
  let childPid: number | undefined;
  try {
    childPid = Number((await fs.readFile(childPidFile, "utf8")).trim());
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
  if (childPid !== undefined) {
    let childAlive = true;
    for (let attempt = 0; attempt < 10 && childAlive; attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 25));
      try {
        process.kill(childPid, 0);
      } catch {
        childAlive = false;
      }
    }
    assert.equal(childAlive, false, "timeout should terminate descendants in Git's process group");
  }

  const repository = await createRepository(t);
  for (let index = 0; index < 20; index += 1) {
    await git(repository, ["branch", `long-branch-name-${index.toString().padStart(2, "0")}`]);
  }
  const boundedService = new GitService({ cacheTtlMs: 0, maxBufferBytes: 160 });
  await assert.rejects(
    boundedService.branches(repository),
    (error) => error instanceof GitServiceError && error.code === "output_limit",
  );
});

test("GitService preserves nested workspace scope in managed worktrees", async (t) => {
  const repository = await createRepository(t);
  const nested = path.join(repository, "packages", "app");
  await fs.mkdir(nested, { recursive: true });
  await fs.writeFile(path.join(nested, "index.ts"), "export {};\n", "utf8");
  await git(repository, ["add", "."]);
  await git(repository, ["commit", "-m", "Add nested workspace"]);
  const root = await temporaryDirectory(t);
  const service = new GitService({ cacheTtlMs: 0 });

  const created = await service.createWorktree(nested, root, "codex/nested");
  assert.equal(created.workspacePath, path.join(created.path, "packages", "app"));
  assert.equal((await fs.stat(created.workspacePath)).isDirectory(), true);
  await service.rollbackWorktree(nested, created);
});

async function worktreeHeadRaceFixture(t: test.TestContext) {
  const repository = await createRepository(t);
  const sourceHead = await git(repository, ["rev-parse", "HEAD"]);
  await git(repository, ["switch", "-c", "external-checkout"]);
  await fs.writeFile(path.join(repository, "README.md"), "external checkout\n", "utf8");
  await git(repository, ["commit", "-am", "External commit"]);
  const externalHead = await git(repository, ["rev-parse", "HEAD"]);
  await git(repository, ["switch", "main"]);

  const root = await temporaryDirectory(t);
  const wrapper = path.join(root, "git-head-race");
  await fs.writeFile(
    wrapper,
    '#!/bin/sh\nif [ "$1" = "worktree" ] && [ "$2" = "add" ]; then\n  /usr/bin/git switch external-checkout || exit $?\nfi\nexec /usr/bin/git "$@"\n',
    { encoding: "utf8", mode: 0o700 },
  );
  const service = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
    readTimeoutMs: 10_000,
    mutationTimeoutMs: 10_000,
  });
  return { repository, root, service, sourceHead, externalHead };
}

test("GitService pins worktree creation to its recorded commit across an external checkout", async (t) => {
  const { repository, root, service, sourceHead, externalHead } = await worktreeHeadRaceFixture(t);
  const created = await service.createWorktree(repository, root, "feature/pinned-worktree");

  assert.equal(await git(repository, ["rev-parse", "HEAD"]), externalHead);
  assert.equal(created.createdFromHead, sourceHead);
  assert.equal(created.head, sourceHead);
  assert.equal(await git(created.path, ["rev-parse", "HEAD"]), sourceHead);
  assert.equal(await fs.readFile(path.join(created.path, "README.md"), "utf8"), "initial\n");

  // Workspace persistence can fail after creation. Its rollback must still own
  // the recorded commit even though another client changed the source checkout.
  await service.rollbackWorktree(repository, created);
  await assert.rejects(fs.access(created.path));
  await assert.rejects(git(repository, ["show-ref", "--verify", `refs/heads/${created.branch}`]));
  assert.equal(await git(repository, ["rev-parse", "HEAD"]), externalHead);
});

test("GitService rolls back a missing nested workspace across an external checkout", async (t) => {
  const { repository, root, service, externalHead } = await worktreeHeadRaceFixture(t);
  const nested = path.join(repository, "untracked-workspace");
  await fs.mkdir(nested);

  await assert.rejects(
    service.createWorktree(nested, root, "feature/missing-nested-worktree"),
    (error: NodeJS.ErrnoException) => error.code === "ENOENT",
  );

  assert.equal((await service.worktrees(repository)).length, 1);
  await assert.rejects(
    git(repository, ["show-ref", "--verify", "refs/heads/feature/missing-nested-worktree"]),
  );
  assert.equal(await git(repository, ["rev-parse", "HEAD"]), externalHead);
  assert.equal((await fs.stat(nested)).isDirectory(), true);
});

test("GitService serializes mutations across linked worktree paths", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const service = new GitService({ cacheTtlMs: 0 });
  const created = await service.createWorktree(repository, root, "codex/linked");

  await Promise.all([
    service.createBranch(repository, "feature/from-main"),
    service.createBranch(created.path, "feature/from-linked"),
  ]);
  const refs = await git(repository, [
    "for-each-ref",
    "--format=%(refname:short)",
    "refs/heads/feature",
  ]);
  assert.deepEqual(refs.split("\n").sort(), ["feature/from-linked", "feature/from-main"]);
});

test("GitService retries a read that crosses a mutation epoch", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const wrapper = path.join(root, "delayed-git");
  const started = path.join(root, "status-started");
  const snapshot = path.join(root, "status-snapshot");
  await fs.writeFile(
    wrapper,
    `#!/bin/sh\nif [ "$1" = "status" ] && [ ! -f '${started}' ]; then\n  /usr/bin/git "$@" > '${snapshot}' || exit $?\n  touch '${started}'\n  sleep 1\n  cat '${snapshot}'\n  exit 0\nfi\nexec /usr/bin/git "$@"\n`,
    { encoding: "utf8", mode: 0o700 },
  );
  const service = new GitService({
    cacheTtlMs: 5_000,
    gitBinary: wrapper,
    readTimeoutMs: 10_000,
  });
  const pendingInfo = service.info(repository);
  let statusStarted = false;
  for (let attempt = 0; attempt < 200; attempt += 1) {
    try {
      await fs.access(started);
      statusStarted = true;
      break;
    } catch {
      await new Promise((resolve) => setTimeout(resolve, 25));
    }
  }
  assert.equal(statusStarted, true, "the delayed status read should start before the mutation");
  await service.createBranch(repository, "feature/during-read");
  assert.equal((await pendingInfo).branch, "feature/during-read");
  assert.equal((await service.info(repository)).branch, "feature/during-read");
});

test("GitService lets a cancelled read leave the queue behind a slow mutation", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const wrapper = path.join(root, "slow-switch-git");
  const started = path.join(root, "switch-started");
  await fs.writeFile(
    wrapper,
    `#!/bin/sh\nif [ "$1" = "switch" ]; then\n  touch '${started}'\n  sleep 3\nfi\nexec /usr/bin/git "$@"\n`,
    { encoding: "utf8", mode: 0o700 },
  );
  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });
  const mutation = service.createBranch(repository, "feature/slow");
  for (let attempt = 0; attempt < 200; attempt += 1) {
    if (
      await fs.access(started).then(
        () => true,
        () => false,
      )
    )
      break;
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  const controller = new AbortController();
  const read = service.worktrees(repository, controller.signal);
  const settled = read.then(
    () => Date.now(),
    () => Date.now(),
  );
  // Let repository discovery finish so the read is queued behind the mutation.
  await new Promise((resolve) => setTimeout(resolve, 500));
  const abortedAt = Date.now();
  controller.abort();
  await assert.rejects(
    read,
    (error: unknown) => error instanceof GitServiceError && error.code === "aborted",
  );
  assert.ok(
    (await settled) - abortedAt < 1_000,
    "the cancelled read must not wait for the push-length mutation",
  );
  await mutation;
  assert.equal(await git(repository, ["branch", "--show-current"]), "feature/slow");
});

test("GitService preserves a timed-out worktree until stable ownership is established", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const wrapper = path.join(root, "git-wrapper");
  await fs.writeFile(
    wrapper,
    '#!/bin/sh\nif [ "$1" = "worktree" ] && [ "$2" = "add" ]; then\n  /usr/bin/git "$@" || exit $?\n  sleep 30\n  exit 0\nfi\nexec /usr/bin/git "$@"\n',
    { encoding: "utf8", mode: 0o700 },
  );
  const service = new GitService({
    gitBinary: wrapper,
    mutationTimeoutMs: 5_000,
    readTimeoutMs: 10_000,
  });
  await assert.rejects(
    service.createWorktree(repository, root, "codex/timeout"),
    (error) =>
      error instanceof GitServiceError &&
      error.code === "command_failed" &&
      /could not fully roll it back/u.test(error.message),
  );
  const worktrees = await service.worktrees(repository);
  const preserved = worktrees.find((worktree) => worktree.branch === "codex/timeout");
  assert.ok(preserved);
  assert.equal((await fs.stat(preserved.path)).isDirectory(), true);
  await git(repository, ["show-ref", "--verify", "refs/heads/codex/timeout"]);

  await git(repository, ["worktree", "remove", "--force", "--", preserved.path]);
  await git(repository, ["update-ref", "-d", "refs/heads/codex/timeout"]);
});

test("GitService preserves an unregistered target directory when worktree creation fails", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const targetRecord = path.join(root, "unregistered-target.txt");
  const wrapper = await writeUnregisteredTargetWrapper(root, targetRecord);
  const service = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
    mutationTimeoutMs: 10_000,
    readTimeoutMs: 10_000,
  });

  await assert.rejects(
    service.createWorktree(repository, root, "codex/unregistered-target"),
    (error) => error instanceof GitServiceError && error.code === "command_failed",
  );

  const target = await fs.readFile(targetRecord, "utf8");
  assert.equal(
    await fs.readFile(path.join(target, "external-sentinel.txt"), "utf8"),
    "external directory must survive\n",
  );
  assert.equal((await service.worktrees(repository)).length, 1);
  await assert.rejects(
    git(repository, ["show-ref", "--verify", "refs/heads/codex/unregistered-target"]),
  );
});

test("GitService managed creation suppresses post-checkout hooks and still preserves rollback dirt", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const hooks = path.join(root, "hooks");
  const targetRecord = path.join(root, "hook-target.txt");
  const lateTargetRecord = path.join(root, "late-target.txt");
  // Simulates what a post-checkout hook would have done before managed
  // creation suppressed hooks: drop a file into the new checkout, then make
  // the post-add verification fail so rollback must inspect the worktree.
  const wrapper = path.join(root, "git-hook-dirt.mjs");
  await fs.writeFile(
    wrapper,
    `#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join } from "node:path";

const args = process.argv.slice(2);
const result = spawnSync("/usr/bin/git", args, {
  cwd: process.cwd(),
  encoding: "utf8",
  env: process.env,
});
if (result.stdout) process.stdout.write(result.stdout);
if (result.stderr) process.stderr.write(result.stderr);
if (result.error) process.exit(1);
if (args[0] === "worktree" && args[1] === "add" && result.status === 0) {
  const separator = args.indexOf("--");
  const target = args[separator + 1];
  writeFileSync(${JSON.stringify(lateTargetRecord)}, target);
  writeFileSync(join(target, "late-sentinel.txt"), "late data must survive\\n");
}
process.exit(result.status ?? 1);
`,
    { encoding: "utf8", mode: 0o700 },
  );
  await fs.mkdir(hooks);
  await fs.writeFile(
    path.join(hooks, "post-checkout"),
    `#!/bin/sh
checkout=$(/usr/bin/git rev-parse --show-toplevel) || exit $?
printf '%s' "$checkout" > '${targetRecord}'
printf 'hook data must survive\\n' > "$checkout/hook-sentinel.txt"
`,
    { encoding: "utf8", mode: 0o700 },
  );
  await git(repository, ["config", "core.hooksPath", hooks]);
  const service = new GitService({ cacheTtlMs: 0, gitBinary: wrapper });
  // Simulate a post-add setup failure so rollback must inspect the new checkout.
  (
    service as unknown as { persistWorktreeOwnership: () => Promise<void> }
  ).persistWorktreeOwnership = async () => {
    throw new GitServiceError("command_failed", "simulated post-add setup failure");
  };

  await assert.rejects(
    service.createWorktree(repository, root, "codex/hook-sentinel"),
    (error) =>
      error instanceof GitServiceError &&
      error.code === "command_failed" &&
      /could not fully roll it back/u.test(error.message),
  );

  // The repository hook never ran during managed creation.
  await assert.rejects(fs.lstat(targetRecord), { code: "ENOENT" });
  // A file dropped into the new checkout still trips the rollback dirty gate,
  // so the worktree and its branch are preserved for review.
  const target = await fs.readFile(lateTargetRecord, "utf8");
  assert.equal(
    await fs.readFile(path.join(target, "late-sentinel.txt"), "utf8"),
    "late data must survive\n",
  );
  assert.equal((await service.worktrees(repository)).length, 2);
  await git(repository, ["show-ref", "--verify", "refs/heads/codex/hook-sentinel"]);
  await git(repository, ["worktree", "remove", "--force", "--", target]);
  await git(repository, ["update-ref", "-d", "refs/heads/codex/hook-sentinel"]);
});

test("GitService rollback preserves a file that appears at the removal boundary", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const targetRecord = path.join(root, "late-target.txt");
  const wrapper = await writeLateRollbackFileWrapper(root, targetRecord);
  const creator = new GitService({ cacheTtlMs: 0 });
  const created = await creator.createWorktree(repository, root, "codex/late-sentinel");
  await fs.writeFile(targetRecord, created.path, "utf8");
  const racingService = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
    mutationTimeoutMs: 10_000,
    readTimeoutMs: 10_000,
  });

  await assert.rejects(
    racingService.rollbackWorktree(repository, created),
    (error) =>
      error instanceof GitServiceError &&
      error.code === "command_failed" &&
      /could not fully roll back/u.test(error.message),
  );

  assert.equal(
    await fs.readFile(path.join(created.path, "late-sentinel.txt"), "utf8"),
    "late data must survive\n",
  );
  assert.equal((await racingService.worktrees(repository)).length, 2);
  await git(repository, ["show-ref", "--verify", "refs/heads/codex/late-sentinel"]);
  await git(repository, ["worktree", "remove", "--force", "--", created.path]);
  await git(repository, ["update-ref", "-d", "refs/heads/codex/late-sentinel"]);
});

test("GitService rollback preserves a branch advanced at its deletion boundary", async (t) => {
  const repository = await createRepository(t);
  const root = await temporaryDirectory(t);
  const creator = new GitService({ cacheTtlMs: 0 });
  const branch = "codex/rollback-ref-race";
  const created = await creator.createWorktree(repository, root, branch);
  const expectedHead = created.createdFromHead;
  const advancedHead = await commitWithParent(
    repository,
    expectedHead,
    "External rollback branch advance",
  );
  const wrapper = await writeRefAdvanceWrapper(root, {
    advancedHead,
    expectedHead,
    refName: `refs/heads/${branch}`,
  });
  const racingService = new GitService({
    cacheTtlMs: 0,
    gitBinary: wrapper,
    mutationTimeoutMs: 5_000,
    readTimeoutMs: 10_000,
  });

  await racingService.rollbackWorktree(repository, created);

  assert.equal(
    await git(repository, ["rev-parse", "--verify", `refs/heads/${branch}`]),
    advancedHead,
  );
  assert.equal((await racingService.worktrees(repository)).length, 1);
  await git(repository, ["update-ref", "-d", `refs/heads/${branch}`]);
});

test("GitService rejects branch/worktree creation in an unborn repository", async (t) => {
  const root = await temporaryDirectory(t);
  const repository = path.join(root, "unborn");
  await fs.mkdir(repository);
  await git(repository, ["init", "--initial-branch=main"]);
  const service = new GitService({ cacheTtlMs: 0 });
  const info = await service.info(repository);
  assert.equal(info.unborn, true);
  assert.equal(info.branch, "main");
  assert.deepEqual((await service.branches(repository)).branches, ["main"]);
  await assert.rejects(
    service.createBranch(repository, "feature/no-head"),
    (error) => error instanceof GitServiceError && error.code === "unborn",
  );
  await assert.rejects(
    service.createWorktree(repository, path.join(root, "worktrees"), "feature/no-head"),
    (error) => error instanceof GitServiceError && error.code === "unborn",
  );
});

test("GitService strips inherited repository-routing environment variables", async (t) => {
  const repository = await createRepository(t);
  const other = await createRepository(t);
  const previousGitDir = process.env.GIT_DIR;
  const previousWorkTree = process.env.GIT_WORK_TREE;
  process.env.GIT_DIR = path.join(other, ".git");
  process.env.GIT_WORK_TREE = other;
  try {
    const info = await new GitService({ cacheTtlMs: 0 }).info(repository);
    assert.equal(info.isRepo, true);
    assert.equal(info.branch, "main");
  } finally {
    if (previousGitDir === undefined) delete process.env.GIT_DIR;
    else process.env.GIT_DIR = previousGitDir;
    if (previousWorkTree === undefined) delete process.env.GIT_WORK_TREE;
    else process.env.GIT_WORK_TREE = previousWorkTree;
  }
});

test("GitService strips inherited command config before installing its reviewed pre-push proxy", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  const inheritedHooks = path.join(root, "inherited-hooks");
  const hookLog = path.join(root, "reviewed-hook-args");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  await fs.mkdir(inheritedHooks);
  await fs.writeFile(
    path.join(inheritedHooks, "pre-push"),
    "#!/bin/sh\necho inherited-hook-ran >&2\nexit 77\n",
    { mode: 0o700 },
  );
  await fs.writeFile(
    path.join(repository, ".git", "hooks", "pre-push"),
    `#!/bin/sh\nprintf '%s\\n%s\\n' "$1" "$2" > ${JSON.stringify(hookLog)}\n`,
    { mode: 0o700 },
  );
  const previousParameters = process.env.GIT_CONFIG_PARAMETERS;
  process.env.GIT_CONFIG_PARAMETERS = `'core.hooksPath=${inheritedHooks}'`;
  try {
    const service = new GitService({ cacheTtlMs: 0 });
    const capability = await service.pushCapability(repository);
    await service.push(repository, {
      destinationBranch: "main",
      expectedBranch: capability.branch!,
      expectedHead: capability.expectedHead!,
      expectedRemoteIdentity: capability.remoteIdentities.origin!,
      remote: "origin",
      setUpstream: false,
    });
  } finally {
    if (previousParameters === undefined) delete process.env.GIT_CONFIG_PARAMETERS;
    else process.env.GIT_CONFIG_PARAMETERS = previousParameters;
  }
  assert.deepEqual((await fs.readFile(hookLog, "utf8")).trim().split("\n"), ["origin", remote]);
});

test("GitService preserves native failure semantics for an executable hook path that is a directory", async (t) => {
  const repository = await createRepository(t);
  const root = path.dirname(repository);
  const remote = path.join(root, "remote.git");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "origin", remote]);
  await fs.mkdir(path.join(repository, ".git", "hooks", "pre-push"));
  const service = new GitService({ cacheTtlMs: 0 });
  const capability = await service.pushCapability(repository);
  await assert.rejects(
    service.push(repository, {
      destinationBranch: "main",
      expectedBranch: capability.branch!,
      expectedHead: capability.expectedHead!,
      expectedRemoteIdentity: capability.remoteIdentities.origin!,
      remote: "origin",
      setUpstream: false,
    }),
    (error) => error instanceof GitServiceError && error.code === "command_failed",
  );
  await assert.rejects(git(remote, ["rev-parse", "refs/heads/main"]));
});

test("GitService redacts credentials from command failures", async (t) => {
  const root = await temporaryDirectory(t);
  const failingGit = path.join(root, "failing-git");
  await fs.writeFile(
    failingGit,
    "#!/bin/sh\necho \"fatal: unable to access 'https://secret-token@example.test/repo?access_token=also-secret'\" >&2\nexit 1\n",
    { encoding: "utf8", mode: 0o700 },
  );
  const service = new GitService({ gitBinary: failingGit });
  await assert.rejects(service.info(root), (error) => {
    assert.equal(error instanceof GitServiceError, true);
    assert.equal((error as GitServiceError).message.includes("secret-token"), false);
    assert.equal((error as GitServiceError).message.includes("also-secret"), false);
    assert.equal((error as GitServiceError).message.includes("***"), true);
    return true;
  });
});

test("GitService fails soft for non-repositories", async (t) => {
  const directory = await temporaryDirectory(t);
  assert.deepEqual(await new GitService().info(directory), { isRepo: false });
});

function gitReadGate() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

// Observe actual command admission while retaining the real Git executable and
// parser. Held responses below exercise races without scheduler-based sleeps.
function observeGitCommands(service: GitService) {
  const runner = service as unknown as {
    run(
      cwd: string,
      args: string[],
      options?: { signal?: AbortSignal },
    ): Promise<{
      stdout: string;
      stderr: string;
      exitCode: number;
    }>;
  };
  const original = runner.run.bind(service);
  const commands: string[][] = [];
  runner.run = (cwd, args, options) => {
    commands.push(args);
    return original(cwd, args, options);
  };
  return { commands, runner };
}

test("GitService shares cold consumers and validates discovery without warm subprocesses", async (t) => {
  const repository = await createRepository(t);
  const service = new GitService({ cacheTtlMs: 60_000 });
  const { commands } = observeGitCommands(service);
  const results = await Promise.all(Array.from({ length: 10 }, () => service.info(repository)));
  assert.ok(results.every((info) => info.branch === "main" && info.uncommitted === 0));
  assert.equal(commands.length, 4, "one discovery and status flight for all consumers");
  commands.length = 0;
  for (let i = 0; i < 10; i++) assert.equal((await service.info(repository)).branch, "main");
  assert.equal(commands.length, 0, "warm reads validate filesystem identity without Git processes");
  t.diagnostic(
    "10 concurrent cold info reads: 4 commands; 10 sequential warm info reads: 0 commands (baseline warm: 30)",
  );
});

test("GitService shares info with branches but keeps external status freshness", async (t) => {
  const repository = await createRepository(t);
  const service = new GitService({ cacheTtlMs: 0 });
  const { commands } = observeGitCommands(service);
  const [info, branches] = await Promise.all([
    service.info(repository),
    service.branches(repository),
  ]);
  assert.equal(info.branch, branches.current);
  assert.equal(commands.filter((args) => args[0] === "status").length, 1);
  commands.length = 0;
  await fs.writeFile(path.join(repository, "external.txt"), "external edit\n");
  assert.equal((await service.info(repository)).uncommitted, 1);
  assert.equal(commands.filter((args) => args[0] === "rev-parse").length, 1);
  assert.equal(commands.filter((args) => args[0] === "status").length, 1);
  await git(repository, ["switch", "-c", "external-ref"]);
  assert.equal((await service.info(repository)).branch, "external-ref");
  await git(repository, ["remote", "add", "example", "https://example.invalid/repo.git"]);
  assert.equal((await service.info(repository)).hasRemote, true);
  assert.ok(
    commands.some((args) => args[0] === "rev-parse"),
    "config changes rediscover routing",
  );
});

test("GitService does not let one cancelled subscriber cancel another", async (t) => {
  const repository = await createRepository(t);
  const service = new GitService();
  const { runner, commands } = observeGitCommands(service);
  const original = runner.run;
  const started = gitReadGate();
  const release = gitReadGate();
  runner.run = async (cwd, args, options) => {
    const result = await original(cwd, args, options);
    if (args[0] === "status") {
      started.resolve();
      await release.promise;
    }
    return result;
  };
  const owner = new AbortController();
  const healthy = new AbortController();
  const first = service.info(repository, owner.signal);
  const rejected = assert.rejects(
    first,
    (error) => error instanceof GitServiceError && error.code === "aborted",
  );
  const second = service.info(repository, healthy.signal);
  try {
    await started.promise;
    owner.abort();
    await rejected;
    release.resolve();
    assert.equal((await second).branch, "main");
    assert.equal(commands.filter((args) => args[0] === "status").length, 1);
  } finally {
    release.resolve();
    owner.abort();
    healthy.abort();
    await Promise.allSettled([first, second]);
  }
});

test("GitService abandons cancelled flights and does not publish their late cache results", async (t) => {
  const repository = await createRepository(t);
  const service = new GitService({ cacheTtlMs: 60_000 });
  const { runner, commands } = observeGitCommands(service);
  const original = runner.run;
  const started = gitReadGate();
  const release = gitReadGate();
  const drained = gitReadGate();
  let heldSignal: AbortSignal | undefined;
  runner.run = async (cwd, args, options) => {
    const result = await original(cwd, args, options);
    if (args[0] === "status" && !heldSignal) {
      heldSignal = options?.signal;
      started.resolve();
      await release.promise;
      drained.resolve();
    }
    return result;
  };
  const owner = new AbortController();
  const pending = service.info(repository, owner.signal);
  const rejected = assert.rejects(
    pending,
    (error) => error instanceof GitServiceError && error.code === "aborted",
  );
  try {
    await started.promise;
    owner.abort();
    await rejected;
    assert.equal(heldSignal?.aborted, true);
    await fs.writeFile(path.join(repository, "after-abort.txt"), "new\n");
    assert.equal((await service.info(repository)).uncommitted, 1);
    release.resolve();
    await drained.promise;
    assert.equal((await service.info(repository)).uncommitted, 1);
    const before = commands.length;
    await assert.rejects(
      service.review(repository, owner.signal),
      (error) => error instanceof GitServiceError && error.code === "aborted",
    );
    assert.equal(commands.length, before, "already-aborted review must not discover a repository");
  } finally {
    release.resolve();
    owner.abort();
    await Promise.allSettled([pending]);
  }
});

test("GitService invalidates read identity for root replacements, aliases and linked pointers", async (t) => {
  const repository = await createRepository(t);
  const replacement = await createRepository(t);
  await git(replacement, ["switch", "-c", "replacement"]);
  const service = new GitService({ cacheTtlMs: 60_000 });
  assert.equal((await service.info(repository)).branch, "main");
  await fs.rename(repository, `${repository}-old`);
  await fs.rename(replacement, repository);
  assert.equal((await service.info(repository)).branch, "replacement");
  const alias = path.join(path.dirname(repository), "alias");
  await fs.symlink(repository, alias, "dir");
  assert.equal((await service.info(alias)).branch, "replacement");
  await fs.unlink(alias);
  await fs.symlink(`${repository}-old`, alias, "dir");
  assert.equal((await service.info(alias)).branch, "main");
  const linked = path.join(path.dirname(repository), "linked");
  const otherLinked = path.join(path.dirname(repository), "other-linked");
  await git(repository, ["worktree", "add", "-b", "linked-branch", linked]);
  await git(`${repository}-old`, ["worktree", "add", "-b", "other-branch", otherLinked]);
  assert.equal((await service.info(linked)).branch, "linked-branch");
  const { commands } = observeGitCommands(service);
  assert.equal((await service.info(linked)).branch, "linked-branch");
  assert.equal(commands.length, 0);
  await fs.copyFile(path.join(otherLinked, ".git"), path.join(linked, ".git"));
  assert.equal((await service.info(linked)).branch, "other-branch");
  // A cached display result must not choose a mutation's repository or branch.
  await service.createBranch(linked, "write-after-pointer-change");
  assert.equal(
    await git(`${repository}-old`, ["rev-parse", "refs/heads/write-after-pointer-change"]),
    await git(`${repository}-old`, ["rev-parse", "HEAD"]),
  );
  await assert.rejects(git(repository, ["rev-parse", "refs/heads/write-after-pointer-change"]));
});

test("GitService retries a read across root replacement and discovers newly nested repositories", async (t) => {
  const repository = await createRepository(t);
  const replacement = await createRepository(t);
  await git(replacement, ["switch", "-c", "new-root"]);
  const service = new GitService({ cacheTtlMs: 60_000 });
  const { runner } = observeGitCommands(service);
  const original = runner.run;
  let swapped = false;
  runner.run = async (cwd, args, options) => {
    const result = await original(cwd, args, options);
    if (args[0] === "status" && !swapped) {
      swapped = true;
      await fs.rename(repository, `${repository}-old`);
      let missingRootError: unknown;
      try {
        await original(cwd, ["remote"], options);
      } catch (error) {
        missingRootError = error;
      } finally {
        await fs.rename(replacement, repository);
      }
      assert.ok(missingRootError, "the real Git command must fail while its cwd is absent");
      throw missingRootError;
    }
    return result;
  };
  assert.equal((await service.info(repository)).branch, "new-root");
  const nested = path.join(repository, "nested");
  await fs.mkdir(nested);
  assert.equal((await service.info(nested)).branch, "new-root");
  await git(nested, ["init", "--initial-branch=nested"]);
  assert.equal((await service.info(nested)).branch, "nested");
});

async function observeReviewReads(t: test.TestContext) {
  const root = await temporaryDirectory(t);
  const probe = await fs.open(path.join(root, "probe"), "w+");
  const prototype = Object.getPrototypeOf(probe) as fs.FileHandle;
  await probe.close();
  const original = prototype.read;
  const metrics = { active: 0, peak: 0, bytes: 0, calls: 0 };
  t.mock.method(
    prototype,
    "read",
    async function (this: fs.FileHandle, ...args: Parameters<fs.FileHandle["read"]>) {
      metrics.active++;
      metrics.peak = Math.max(metrics.peak, metrics.active);
      metrics.calls++;
      try {
        const result = await Reflect.apply(original, this, args);
        metrics.bytes += result.bytesRead;
        return result;
      } finally {
        metrics.active--;
      }
    },
  );
  return metrics;
}

test("GitService bounds wide untracked statistics and reuses verified counts", async (t) => {
  const repository = await createRepository(t);
  const contents = "line\n".repeat(200);
  for (let i = 0; i < 100; i++)
    await fs.writeFile(path.join(repository, `file-${String(i).padStart(3, "0")}.txt`), contents);
  const metrics = await observeReviewReads(t);
  const service = new GitService({ cacheTtlMs: 0, reviewStatsMaxBytes: 10_010 });
  const first = await service.review(repository);
  assert.equal(first.files.length, 100);
  assert.equal(first.summary.additions, 2000);
  assert.equal(first.summary.unavailableStats, 90);
  assert.equal(
    first.commit.allowed,
    true,
    "display stats budget does not weaken the independent commit snapshot",
  );
  assert.ok(
    metrics.peak >= 1 && metrics.peak <= 16,
    `expected bounded read concurrency <= 16, got ${metrics.peak}`,
  );
  assert.equal(metrics.bytes, 10_000);
  const second = await service.review(repository);
  assert.equal(
    second.summary.unavailableStats,
    80,
    "verified cached counts cost no file-read budget",
  );
  assert.equal(metrics.bytes, 20_000);
  const edited = path.join(repository, "file-000.txt");
  await fs.writeFile(edited, "changed\n");
  const third = await service.review(repository);
  assert.equal(third.files.find((file) => file.path === "file-000.txt")?.additions, 1);
  assert.notEqual(third.commit.snapshot, first.commit.snapshot);
  await assert.rejects(
    service.commit(repository, {
      message: "Stale budgeted review",
      expectedSnapshot: first.commit.snapshot!,
      mode: "all",
    }),
    (error) => error instanceof GitServiceError && error.code === "stale_snapshot",
  );
  t.diagnostic(
    `100 untracked files of 1,000 bytes; first refresh: 10,000 fallback bytes, peak ${metrics.peak} reads (<=16), 90 explicitly unavailable stats`,
  );
});

test("GitService cancels bounded line inspection and rejects post-stat growth counts", async (t) => {
  const repository = await createRepository(t);
  const target = path.join(repository, "untracked.txt");
  await fs.writeFile(target, "a\n".repeat(100_000));
  const root = await temporaryDirectory(t);
  const probe = await fs.open(path.join(root, "probe"), "w+");
  const prototype = Object.getPrototypeOf(probe) as fs.FileHandle;
  await probe.close();
  const original = prototype.read;
  const owner = new AbortController();
  let calls = 0;
  t.mock.method(
    prototype,
    "read",
    async function (this: fs.FileHandle, ...args: Parameters<fs.FileHandle["read"]>) {
      const result = await Reflect.apply(original, this, args);
      calls++;
      owner.abort();
      return result;
    },
  );
  const service = new GitService();
  await assert.rejects(
    service.review(repository, owner.signal),
    (error) => error instanceof GitServiceError && error.code === "aborted",
  );
  // Allow cancellation cleanup to close its descriptor before inspecting again.
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(calls, 1);
  t.mock.restoreAll();
  let grew = false;
  let bytes = 0;
  t.mock.method(
    prototype,
    "read",
    async function (this: fs.FileHandle, ...args: Parameters<fs.FileHandle["read"]>) {
      if (!grew) {
        grew = true;
        await fs.appendFile(target, "late\n".repeat(100_000));
      }
      const result = await Reflect.apply(original, this, args);
      bytes += result.bytesRead;
      return result;
    },
  );
  const review = await service.review(repository);
  assert.equal(review.summary.unavailableStats, 1);
  assert.equal(review.files[0].additions, undefined);
  assert.equal(bytes, 200_001, "growth is capped at original size plus one EOF probe");
});

test("GitService keeps the default freshness deadline and invalidates linked consumers on mutation", async (t) => {
  const repository = await createRepository(t);
  const linked = path.join(path.dirname(repository), "linked-freshness");
  await git(repository, ["worktree", "add", "-b", "linked", linked]);
  const service = new GitService();
  let now = Date.now();
  t.mock.method(Date, "now", () => now);
  const { commands } = observeGitCommands(service);
  await service.info(repository);
  await service.branches(linked);
  commands.length = 0;
  await service.info(repository);
  assert.equal(commands.length, 0);
  now += 1001;
  await fs.writeFile(path.join(repository, "external-freshness.txt"), "changed\n");
  assert.equal((await service.info(repository)).uncommitted, 1);
  assert.equal(
    commands.length,
    2,
    "the existing one-second TTL still expires discovery and status while reusing remote hints",
  );
  assert.deepEqual(
    commands.map((args) => args[0]),
    ["rev-parse", "status"],
  );
  await service.createBranch(repository, "fresh-mutation");
  assert.ok(
    (await service.branches(linked)).branches.includes("fresh-mutation"),
    "common-directory mutation invalidates a linked consumer immediately",
  );
});

test("GitService retries config and linked common-directory changes during discovery", async (t) => {
  const repository = await createRepository(t);
  const other = await createRepository(t);
  const service = new GitService({ cacheTtlMs: 60_000 });
  const { runner } = observeGitCommands(service);
  const original = runner.run;
  let moved = false;
  runner.run = async (cwd, args, options) => {
    const result = await original(cwd, args, options);
    if (args[0] === "rev-parse" && args.includes("--show-toplevel") && !moved) {
      moved = true;
      await git(repository, ["config", "core.worktree", other]);
    }
    return result;
  };
  await service.info(repository);
  const review = await service.review(repository);
  assert.equal(
    review.commit.repositoryRoot,
    false,
    "a racing core.worktree change cannot authorize a root-only display capability",
  );
  assert.equal(await git(repository, ["rev-parse", "--show-toplevel"]), await fs.realpath(other));

  await git(repository, ["config", "--unset", "core.worktree"]);
  const linked = path.join(path.dirname(repository), "linked-routing-race");
  await git(repository, ["worktree", "add", "-b", "linked-routing", linked]);
  await git(other, ["branch", "other-only"]);
  const admin = await git(linked, ["rev-parse", "--absolute-git-dir"]);
  const otherCommon = await fs.realpath(path.join(other, ".git"));
  const linkedService = new GitService({ cacheTtlMs: 60_000 });
  const linkedObserver = observeGitCommands(linkedService);
  const linkedRun = linkedObserver.runner.run;
  let switched = false;
  linkedObserver.runner.run = async (cwd, args, options) => {
    const result = await linkedRun(cwd, args, options);
    if (args[0] === "rev-parse" && args.includes("--git-common-dir") && !switched) {
      switched = true;
      const pointer = path.join(admin, "commondir");
      await fs.rename(pointer, `${pointer}-old`);
      let missingPointerError: unknown;
      try {
        await linkedRun(cwd, ["rev-parse", "--show-toplevel"], options);
      } catch (error) {
        missingPointerError = error;
      } finally {
        await fs.writeFile(pointer, `${otherCommon}\n`);
        await fs.rm(`${pointer}-old`);
      }
      assert.ok(
        missingPointerError,
        "discovery must fail while its common-directory pointer is absent",
      );
      throw missingPointerError;
    }
    return result;
  };
  const branches = await linkedService.branches(linked);
  assert.ok(branches.branches.includes("other-only"));
  assert.equal(
    linkedObserver.commands.filter(
      (args) => args[0] === "rev-parse" && args[1] === "--is-inside-work-tree",
    ).length,
    2,
    "changed commondir must rediscover the mutation epoch owner",
  );
  // Mutation in the new common dir must invalidate the linked display cache.
  await linkedService.createBranch(other, "after-routing-race");
  assert.ok((await linkedService.branches(linked)).branches.includes("after-routing-race"));
});

test("GitService rejects late cache publications from a replaced root across aliases", async (t) => {
  for (const kind of ["info", "branches"] as const) {
    const repository = await createRepository(t);
    const replacement = await createRepository(t);
    await git(replacement, ["switch", "-c", "after-swap"]);
    const alias = path.join(path.dirname(repository), "second-reader");
    await fs.symlink(repository, alias, "dir");
    const service = new GitService({ cacheTtlMs: 60_000 });
    const { runner } = observeGitCommands(service);
    const original = runner.run;
    const held = gitReadGate();
    const releaseOldRead = gitReadGate();
    const oldProofBlocked = gitReadGate();
    const releaseOldProof = gitReadGate();
    const oldInfoFinished = gitReadGate();
    let readingNewRoot = false;
    let heldOnce = false;
    const activeCommands = new Set<ReturnType<typeof original>>();
    runner.run = async (cwd, args, options) => {
      const pending = original(cwd, args, options);
      activeCommands.add(pending);
      let result: Awaited<typeof pending>;
      try {
        result = await pending;
      } finally {
        activeCommands.delete(pending);
      }
      const hold =
        kind === "info"
          ? args[0] === "status"
          : args[0] === "for-each-ref" && args.includes("refs/heads");
      if (hold && !heldOnce) {
        heldOnce = true;
        // Hold a complete old command batch: this fixture tests late cache
        // publication, while the adjacent test covers missing-root failures.
        await Promise.all([...activeCommands]);
        if (kind === "branches") await oldInfoFinished.promise;
        held.resolve();
        await releaseOldRead.promise;
      } else if (readingNewRoot && args[0] === "rev-parse" && args.includes("--git-common-dir")) {
        releaseOldRead.resolve();
        await oldProofBlocked.promise;
      }
      return result;
    };
    const internals = service as unknown as {
      setCached(
        cache: unknown,
        key: string,
        commonDir: string,
        value: { branch?: string; current?: string },
        identity?: string,
      ): void;
      repositorySignature(paths: string[]): Promise<string | undefined>;
    };
    const setCached = internals.setCached.bind(service);
    const signature = internals.repositorySignature.bind(service);
    let blockNextProof = false;
    internals.setCached = (cache, key, commonDir, value, identity) => {
      setCached(cache, key, commonDir, value, identity);
      if (value.branch === "main" && value.current === undefined) oldInfoFinished.resolve();
      if (readingNewRoot && (kind === "info" ? value.branch === "main" : value.current === "main"))
        blockNextProof = true;
    };
    internals.repositorySignature = async (paths) => {
      const result = await signature(paths);
      if (blockNextProof) {
        blockNextProof = false;
        oldProofBlocked.resolve();
        await releaseOldProof.promise;
      }
      return result;
    };
    const oldRead = service[kind](repository);
    void oldRead.catch(() => undefined);
    let newRead: ReturnType<typeof service.info> | ReturnType<typeof service.branches> | undefined;
    try {
      await held.promise;
      await fs.rename(repository, `${repository}-old`);
      await fs.rename(replacement, repository);
      readingNewRoot = true;
      newRead = service[kind](alias);
      const value = await newRead;
      assert.equal(
        "branches" in value ? value.current : value.branch,
        "after-swap",
        `${kind} must not reuse the old identity's late result`,
      );
      if ("branches" in value) assert.ok(value.branches.includes("after-swap"));
      releaseOldProof.resolve();
      const refreshed = await oldRead;
      assert.equal("branches" in refreshed ? refreshed.current : refreshed.branch, "after-swap");
    } finally {
      releaseOldRead.resolve();
      oldProofBlocked.resolve();
      releaseOldProof.resolve();
      await Promise.allSettled([oldRead, newRead]);
    }
  }
});

test("GitService keeps nested readers independent across ancestor replacement", async (t) => {
  const repository = await createRepository(t);
  const replacement = await createRepository(t);
  const nested = path.join(repository, "nested");
  await fs.mkdir(nested);
  await fs.mkdir(path.join(replacement, "nested"));
  await git(replacement, ["switch", "-c", "new-ancestor"]);
  const service = new GitService({ cacheTtlMs: 60_000 });
  const { runner } = observeGitCommands(service);
  const run = runner.run;
  const started = gitReadGate();
  const release = gitReadGate();
  const laterStatus = gitReadGate();
  let held = false;
  runner.run = async (cwd, args, options) => {
    const result = await run(cwd, args, options);
    if (args[0] === "status") {
      if (!held) {
        held = true;
        started.resolve();
        await release.promise;
      } else laterStatus.resolve();
    }
    return result;
  };
  const earlier = service.info(nested);
  void earlier.catch(() => undefined);
  let later: ReturnType<typeof service.info> | undefined;
  try {
    await started.promise;
    await fs.rename(repository, `${repository}-old`);
    await fs.rename(replacement, repository);
    later = service.info(nested);
    // A finite rejection timer makes an incorrectly joined old flight fail
    // without allowing fixture teardown to strand its held request.
    let timeout: ReturnType<typeof setTimeout> | undefined;
    try {
      await Promise.race([
        laterStatus.promise,
        new Promise<never>((_, reject) => {
          timeout = setTimeout(
            () => reject(new Error("new nested reader joined the previous ancestor's flight")),
            5000,
          );
        }),
      ]);
    } finally {
      clearTimeout(timeout);
    }
    assert.equal((await later).branch, "new-ancestor");
  } finally {
    release.resolve();
    await Promise.allSettled([earlier, later]);
  }
});

test("GitService verifies cached counts against the file opened after path resolution", async (t) => {
  const repository = await createRepository(t);
  const filePath = path.join(repository, "cached-count.txt");
  await fs.writeFile(filePath, "one\n");
  const service = new GitService();
  assert.equal((await service.review(repository)).files[0]?.additions, 1);
  const canonical = await fs.realpath(filePath);
  const original = fsPromises.realpath;
  let replaced = false;
  t.mock.method(fsPromises, "realpath", async (...args: Parameters<typeof original>) => {
    const value = await Reflect.apply(original, fsPromises, args);
    if (String(value) === canonical && !replaced) {
      replaced = true;
      const next = `${filePath}.replacement`;
      await fs.writeFile(next, "two\nrows\n");
      await fs.rename(next, filePath);
    }
    return value;
  });
  syncBuiltinESMExports();
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  });
  const raced = await service.review(repository);
  assert.equal(replaced, true);
  assert.equal(
    raced.files[0]?.additions,
    undefined,
    "a replaced path must not receive the prior inode's cached count",
  );
  assert.equal(raced.summary.unavailableStats, 1);
  assert.equal((await service.review(repository)).files[0]?.additions, 2);
});

test("GitService reuses proven snapshot symlink counts without extra budgeted target reads", async (t) => {
  const repository = await createRepository(t);
  const link = path.join(repository, "link.txt");
  await fs.symlink("first", link);
  const service = new GitService({ reviewStatsMaxBytes: 0 });
  const original = fsPromises.readlink;
  let reads = 0;
  let replaceWith: string | undefined;
  t.mock.method(fsPromises, "readlink", async (...args: Parameters<typeof original>) => {
    const value = await Reflect.apply(original, fsPromises, args);
    if (String(args[0]).endsWith("/link.txt")) {
      reads++;
      if (replaceWith !== undefined) {
        await fs.unlink(link);
        await fs.symlink(replaceWith, link);
        replaceWith = undefined;
      }
    }
    return value;
  });
  syncBuiltinESMExports();
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  });
  const review = await service.review(repository);
  assert.equal(
    review.files[0]?.additions,
    1,
    "stable snapshot data needs no additional statistics byte budget",
  );
  assert.equal(reads, 1, "only the independent authoritative snapshot reads the link target");
  for (const target of ["a\nb\n!", "longer-target".repeat(50)]) {
    replaceWith = target;
    reads = 0;
    const raced = await service.review(repository);
    assert.equal(reads, 1);
    assert.equal(
      raced.files[0]?.additions,
      undefined,
      "same-size and growing replacement links must lose their count proof",
    );
    assert.equal(raced.summary.unavailableStats, 1);
  }
});

test("GitService never rereads replaced symlink targets against an obsolete byte reservation", async (t) => {
  const repository = await createRepository(t);
  const link = path.join(repository, "racing-link.txt");
  await fs.symlink("first", link);
  const originalStat = fsPromises.lstat;
  const originalLink = fsPromises.readlink;
  let snapshotFinished = false;
  let replacement: string | undefined;
  let fallbackBytes = 0;
  t.mock.method(fsPromises, "lstat", async (...args: Parameters<typeof originalStat>) => {
    const value = await Reflect.apply(originalStat, fsPromises, args);
    if (snapshotFinished && replacement && String(args[0]).endsWith("/racing-link.txt")) {
      await fs.unlink(link);
      await fs.symlink(replacement, link);
      replacement = undefined;
    }
    return value;
  });
  t.mock.method(fsPromises, "readlink", async (...args: Parameters<typeof originalLink>) => {
    const value = await Reflect.apply(originalLink, fsPromises, args);
    if (snapshotFinished && String(args[0]).endsWith("/racing-link.txt"))
      fallbackBytes += Buffer.byteLength(value);
    return value;
  });
  syncBuiltinESMExports();
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  });
  for (const target of ["a\nb\n!", "longer-target".repeat(50)]) {
    snapshotFinished = false;
    replacement = undefined;
    await fs.unlink(link);
    await fs.symlink("first", link);
    const service = new GitService({ reviewStatsMaxBytes: 6 });
    const internals = service as unknown as {
      reviewSnapshot(...args: unknown[]): Promise<unknown>;
    };
    const snapshot = internals.reviewSnapshot.bind(service);
    internals.reviewSnapshot = async (...args) => {
      const result = await snapshot(...args);
      snapshotFinished = true;
      return result;
    };
    replacement = target;
    fallbackBytes = 0;
    const review = await service.review(repository);
    assert.equal(replacement, undefined, "the fixture must replace the link after fallback lstat");
    assert.equal(review.files[0]?.additions, undefined);
    assert.equal(review.summary.unavailableStats, 1);
    assert.ok(
      fallbackBytes <= 6,
      "fallback target IO must fit the reserved aggregate budget even if the link grows",
    );
  }
});

test("GitService keeps indirect core.worktree readers independent across ancestor replacement", async (t) => {
  const repository = await createRepository(t);
  const checkout = path.dirname(repository);
  await fs.copyFile(path.join(repository, "README.md"), path.join(checkout, "README.md"));
  await git(repository, ["config", "core.worktree", checkout]);
  assert.equal(await git(repository, ["rev-parse", "--is-inside-work-tree"]), "true");
  const service = new GitService({ cacheTtlMs: 60_000 });
  const { runner } = observeGitCommands(service);
  const run = runner.run;
  const started = gitReadGate();
  const release = gitReadGate();
  const laterStatus = gitReadGate();
  let held = false;
  let initialCount = 0;
  runner.run = async (cwd, args, options) => {
    const result = await run(cwd, args, options);
    if (args[0] === "status") {
      if (!held) {
        held = true;
        initialCount = parseGitStatus(result.stdout).uncommitted;
        started.resolve();
        await release.promise;
      } else laterStatus.resolve();
    }
    return result;
  };
  const earlier = service.info(repository);
  void earlier.catch(() => undefined);
  let later: ReturnType<typeof service.info> | undefined;
  try {
    await Promise.race([
      started.promise,
      earlier.then(() => {
        throw new Error("expected status admission");
      }),
    ]);
    const previous = `${checkout}-old`;
    await fs.rename(checkout, previous);
    t.after(() => fs.rm(previous, { recursive: true, force: true }));
    await fs.mkdir(checkout);
    await fs.rename(path.join(previous, "repository"), repository);
    await fs.copyFile(path.join(repository, "README.md"), path.join(checkout, "README.md"));
    await fs.writeFile(path.join(checkout, "fresh.txt"), "new checkout\n");
    later = service.info(repository);
    let timeout: ReturnType<typeof setTimeout> | undefined;
    try {
      await Promise.race([
        laterStatus.promise,
        new Promise<never>((_, reject) => {
          timeout = setTimeout(
            () => reject(new Error("indirect checkout joined a prior root's status flight")),
            5000,
          );
        }),
      ]);
    } finally {
      clearTimeout(timeout);
    }
    assert.equal((await later).uncommitted, initialCount + 1);
  } finally {
    release.resolve();
    await Promise.allSettled([earlier, later]);
  }
});

test("GitService validates public info after joining branch-owned status work", async (t) => {
  const repository = await createRepository(t);
  const replacement = await createRepository(t);
  await git(replacement, ["switch", "-c", "new-root"]);
  const service = new GitService({ cacheTtlMs: 60_000 });
  const { runner } = observeGitCommands(service);
  const run = runner.run;
  const statusStarted = gitReadGate();
  const releaseStatus = gitReadGate();
  const infoJoined = gitReadGate();
  let held = false;
  runner.run = async (cwd, args, options) => {
    const result = await run(cwd, args, options);
    if (args[0] === "status" && !held) {
      held = true;
      statusStarted.resolve();
      await releaseStatus.promise;
    }
    return result;
  };
  const internals = service as unknown as {
    sharedRead<T>(
      key: string,
      signal: AbortSignal | undefined,
      operation: (signal: AbortSignal) => Promise<T>,
    ): Promise<T>;
  };
  const sharedRead = internals.sharedRead.bind(service);
  const subscriptions = new Map<string, number>();
  internals.sharedRead = (key, signal, operation) => {
    const result = sharedRead(key, signal, operation);
    if (key.startsWith("[")) {
      const kind = (JSON.parse(key) as string[])[0];
      const count = (subscriptions.get(kind) ?? 0) + 1;
      subscriptions.set(kind, count);
      // Both the prior mixed flight and the distinct raw-status flight must
      // have admitted the second subscriber before replacing the repository.
      if ((kind === "info" || kind === "repository-info") && count === 2) infoJoined.resolve();
    }
    return result;
  };
  const branches = service.branches(repository);
  void branches.catch(() => undefined);
  let info: ReturnType<typeof service.info> | undefined;
  try {
    await statusStarted.promise;
    info = service.info(repository);
    await infoJoined.promise;
    await fs.rename(repository, `${repository}-old`);
    await fs.rename(replacement, repository);
    releaseStatus.resolve();
    assert.equal((await info).branch, "new-root");
    assert.equal((await branches).current, "new-root");
  } finally {
    releaseStatus.resolve();
    await Promise.allSettled([branches, info]);
  }
});

test("a commit counts once, and a refused commit counts nothing", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const repository = await createRepository(t);
  const service = new GitService({ cacheTtlMs: 0 });
  await fs.writeFile(path.join(repository, "changed.txt"), "changed\n");
  const review = await service.review(repository);
  await service.commit(repository, {
    expectedSnapshot: review.commit.snapshot!,
    message: "Counted",
    mode: "all",
  });
  assert.deepEqual(sent, [{ event: "git_commit", props: {} }]);

  await fs.writeFile(path.join(repository, "again.txt"), "again\n");
  await assert.rejects(
    service.commit(repository, {
      expectedSnapshot: review.commit.snapshot!,
      message: "Stale",
      mode: "all",
    }),
  );
  assert.equal(sent.length, 1);
});

test("GitService diff uses lightweight snapshots without numstat/var storms and preserves stale_snapshot", async (t) => {
  const repository = await createRepository(t);
  await fs.writeFile(path.join(repository, "tracked.txt"), "base\n");
  await git(repository, ["add", "tracked.txt"]);
  await git(repository, ["commit", "-m", "Add tracked file"]);
  await fs.writeFile(path.join(repository, "tracked.txt"), "updated\n");
  await fs.writeFile(path.join(repository, "untracked.txt"), "brand new\n");

  const service = new GitService({ cacheTtlMs: 60_000 });
  const review = await service.review(repository);
  const { commands, runner } = observeGitCommands(service);

  const trackedDiff = await service.diff(repository, {
    expectedSnapshot: review.commit.snapshot!,
    path: "tracked.txt",
  });
  assert.match(trackedDiff.patch, /\+updated/);
  assert.ok(commands.length <= 5, `expected <=5 commands on tracked diff, got ${commands.length}`);
  assert.equal(
    commands.some((args) => args.includes("--numstat") || args[0] === "var"),
    false,
  );

  commands.length = 0;
  const untrackedDiff = await service.diff(repository, {
    expectedSnapshot: review.commit.snapshot!,
    path: "untracked.txt",
  });
  assert.match(untrackedDiff.patch, /\+brand new/);
  assert.ok(
    commands.length <= 4,
    `expected <=4 commands on untracked diff, got ${commands.length}`,
  );
  assert.equal(
    commands.some((args) => args[0] === "diff" || args.includes("--verify")),
    false,
  );

  // Mid-diff file mutation triggers second-snapshot stale_snapshot rejection.
  const originalRun = runner.run.bind(service);
  let mutatedMidDiff = false;
  runner.run = async (cwd, args, options) => {
    const res = await originalRun(cwd, args, options);
    if (!mutatedMidDiff && args[0] === "diff") {
      mutatedMidDiff = true;
      await fs.writeFile(path.join(repository, "tracked.txt"), "mutated during diff\n");
    }
    return res;
  };
  await assert.rejects(
    service.diff(repository, {
      expectedSnapshot: review.commit.snapshot!,
      path: "tracked.txt",
    }),
    (error) => error instanceof GitServiceError && error.code === "stale_snapshot",
  );
});

test("GitService hashes cold untracked review files in a single pass and batches operation blockers", async (t) => {
  const repository = await createRepository(t);
  const coldTarget = path.join(repository, "cold-untracked.txt");
  const coldContents = "one\ntwo\nthree\n";
  await fs.writeFile(coldTarget, coldContents);

  const service = new GitService({ cacheTtlMs: 60_000 });
  const internals = service as unknown as {
    snapshotFileCache: Map<string, { digest: string; signature: string }>;
    reviewSnapshot(...args: unknown[]): Promise<unknown>;
  };
  let preSeededDigest: string | undefined;
  const originalReviewSnapshot = internals.reviewSnapshot.bind(service);
  internals.reviewSnapshot = async (...args) => {
    const canonicalRepo = await fs.realpath(repository);
    preSeededDigest = internals.snapshotFileCache.get(
      `${canonicalRepo}\u0000cold-untracked.txt`,
    )?.digest;
    return originalReviewSnapshot(...args);
  };

  const coldReview = await service.review(repository);
  const entry = coldReview.files.find((file) => file.path === "cold-untracked.txt");
  assert.equal(entry?.additions, 3);
  assert.equal(coldReview.commit.allowed, true);
  assert.equal(
    preSeededDigest,
    createHash("sha256").update(coldContents).digest("hex"),
    "Phase A must hash cold untracked files in its single read pass before reviewSnapshot runs",
  );

  // Batched inProgressOperation / commitStateBlocker checks split-index and operation priority in 1 spawn.
  await fs.writeFile(path.join(repository, ".git", "CHERRY_PICK_HEAD"), "0".repeat(40) + "\n");
  const cherryPick = await service.review(repository);
  assert.equal(cherryPick.commit.allowed, false);
  assert.match(cherryPick.commit.reason ?? "", /cherry-pick/u);

  // MERGE_HEAD takes priority over CHERRY_PICK_HEAD.
  await fs.writeFile(path.join(repository, ".git", "MERGE_HEAD"), "0".repeat(40) + "\n");
  const mergeReview = await service.review(repository);
  assert.match(mergeReview.commit.reason ?? "", /merge/u);

  await fs.rm(path.join(repository, ".git", "MERGE_HEAD"));
  await fs.rm(path.join(repository, ".git", "CHERRY_PICK_HEAD"));
  await git(repository, ["update-index", "--split-index"]);
  const { commands } = observeGitCommands(service);
  const splitIndexReview = await service.review(repository);
  assert.equal(splitIndexReview.commit.allowed, false);
  assert.match(splitIndexReview.commit.reason ?? "", /split-index/u);
  assert.equal(
    commands.filter((args) => args[0] === "rev-parse" && args.includes("--git-path")).length,
    1,
    "all in-progress operation paths and shared-index-path are checked in 1 rev-parse spawn",
  );
});

test("GitService invalidates remote hints on remote set-head and shares branches ref query", async (t) => {
  const repository = await createRepository(t);
  const canonicalRepository = await fs.realpath(repository);
  const remote = path.join(path.dirname(repository), "upstream.git");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=trunk"]);
  await git(repository, ["branch", "-m", "trunk"]);
  let now = Date.now();
  t.mock.method(Date, "now", () => now);
  const service = new GitService({ cacheTtlMs: 1_000 });

  assert.equal((await service.info(repository)).hasRemote, false);

  await git(repository, ["remote", "add", "origin", remote]);
  await git(repository, ["push", "-u", "origin", "trunk"]);
  await git(repository, ["remote", "set-url", "origin", "https://example.invalid/acme/demo.git"]);
  now += 1_500;
  const afterPush = await service.info(repository);
  assert.equal(afterPush.hasRemote, true);
  assert.equal(afterPush.defaultBranch, undefined);
  assert.equal(
    service.cachedRepositoryIdentity(canonicalRepository)?.canonicalKey,
    "example.invalid/acme/demo",
  );

  await git(repository, ["remote", "set-head", "origin", "trunk"]);
  now += 1_500;
  const afterSetHead = await service.info(repository);
  assert.equal(afterSetHead.defaultBranch, "trunk");

  // Expire infoCache TTL while remote hints stay valid -> steady-state info uses 2 commands and retains identity.
  now += 1_500;
  const { commands } = observeGitCommands(service);
  const steadyInfo = await service.info(repository);
  assert.equal(steadyInfo.hasRemote, true);
  assert.equal(steadyInfo.defaultBranch, "trunk");
  assert.equal(
    service.cachedRepositoryIdentity(canonicalRepository)?.canonicalKey,
    "example.invalid/acme/demo",
  );
  assert.deepEqual(
    commands.map((args) => args[0]),
    ["rev-parse", "status"],
  );

  // branches() uses 1 combined for-each-ref covering both refs/heads and refs/remotes.
  commands.length = 0;
  now += 1_500;
  const branches = await service.branches(repository);
  assert.ok(branches.branches.includes("trunk"));
  assert.ok(branches.remoteBranches.includes("origin/trunk"));
  assert.equal(commands.filter((args) => args[0] === "for-each-ref").length, 1);
});

test("GitService inspectPushCapability batches remote config for dotted remotes and excludes pushurl-only entries", async (t) => {
  const repository = await createRepository(t);
  const remote = path.join(path.dirname(repository), "dotted.git");
  await fs.mkdir(remote);
  await git(remote, ["init", "--bare", "--initial-branch=main"]);
  await git(repository, ["remote", "add", "My.Team.Remote", remote]);
  await git(repository, ["config", "remote.My.Team.Remote.receivepack", "git-receive-pack"]);
  await git(repository, ["config", "remote.My.Team.Remote.proxyAuthMethod", "anyauth"]);
  await git(repository, ["config", "remote.onlypush.pushurl", remote]);
  await git(repository, ["push", "-u", "My.Team.Remote", "main"]);

  await fs.writeFile(path.join(repository, "README.md"), "ahead\n");
  await git(repository, ["add", "README.md"]);
  await git(repository, ["commit", "-m", "Ahead commit"]);

  const service = new GitService({ cacheTtlMs: 0 });
  const { commands } = observeGitCommands(service);
  const capability = await service.pushCapability(repository);
  assert.equal(capability.allowed, true);
  assert.deepEqual(capability.remotes, ["My.Team.Remote"]);
  assert.equal(capability.suggestedRemote, "My.Team.Remote");
  assert.equal(
    commands.some((args) => args[0] === "remote" && args.length === 1),
    false,
  );

  const pushed = await service.push(repository, {
    remote: "My.Team.Remote",
    destinationBranch: "main",
    expectedBranch: capability.branch!,
    expectedHead: capability.expectedHead!,
    expectedRemoteIdentity: capability.remoteIdentities["My.Team.Remote"]!,
    setUpstream: false,
  });
  assert.equal(pushed.branch, "main");
});

test("GitService comparisonDiff verifies refs directly, handles renames, and detects stale commits", async (t) => {
  const repository = await createRepository(t);
  await fs.writeFile(path.join(repository, "old-name.txt"), "hello world\n");
  await git(repository, ["add", "old-name.txt"]);
  await git(repository, ["commit", "-m", "Add old-name.txt"]);
  await git(repository, ["switch", "-c", "feature"]);
  await git(repository, ["mv", "old-name.txt", "new-name.txt"]);
  await git(repository, ["commit", "-m", "Rename file"]);

  const service = new GitService({ cacheTtlMs: 60_000 });
  const comparison = await service.compare(repository, "refs/heads/main");
  const { commands } = observeGitCommands(service);

  const renameDiff = await service.comparisonDiff(repository, {
    targetRef: "refs/heads/main",
    expectedHead: comparison.expectedHead,
    expectedTarget: comparison.expectedTarget,
    mergeBase: comparison.mergeBase,
    path: "new-name.txt",
  });
  assert.match(renameDiff.patch, /rename from old-name\.txt/);
  assert.match(renameDiff.patch, /rename to new-name\.txt/);
  assert.ok(
    commands.length <= 6,
    `expected <=6 commands on comparisonDiff, got ${commands.length}`,
  );
  assert.equal(
    commands.some((args) => args[0] === "rev-list" || args.includes("--numstat")),
    false,
  );

  // Moving HEAD causes stale_snapshot rejection instead of serving stale comparison.
  await fs.writeFile(path.join(repository, "extra.txt"), "extra\n");
  await git(repository, ["add", "extra.txt"]);
  await git(repository, ["commit", "-m", "Advance HEAD"]);
  await assert.rejects(
    service.comparisonDiff(repository, {
      targetRef: "refs/heads/main",
      expectedHead: comparison.expectedHead,
      expectedTarget: comparison.expectedTarget,
      mergeBase: comparison.mergeBase,
      path: "new-name.txt",
    }),
    (error) => error instanceof GitServiceError && error.code === "stale_snapshot",
  );
});

test("parseGitReviewStatus and parseGitNameStatus preserve exact numeric, Unicode, and mixed-case sort parity", () => {
  const unsorted = [
    "pkg-10/file-2.ts",
    "pkg-2/file-10.ts",
    "pkg-2/file-2.ts",
    "pkg-1/file-100.ts",
    "pkg-1/file-20.ts",
    "Alpha.ts",
    "alpha.ts",
    "Beta.ts",
    "beta.ts",
    "café.ts",
    "cafe.ts",
    "α-10.ts",
    "α-2.ts",
    "dir/sub-10/a.ts",
    "dir/sub-2/z.ts",
  ];
  const expected = unsorted
    .slice()
    .sort((left, right) => left.localeCompare(right, undefined, { numeric: true }));

  const statusRaw = `${unsorted.map((filePath) => `? ${filePath}`).join("\u0000")}\u0000`;
  const parsedStatus = parseGitReviewStatus(statusRaw);
  assert.deepEqual(
    parsedStatus.map((file) => file.path),
    expected,
  );

  const nameStatusRaw = `${unsorted.map((filePath) => `A\u0000${filePath}`).join("\u0000")}\u0000`;
  const parsedNameStatus = parseGitNameStatus(nameStatusRaw);
  assert.deepEqual(
    parsedNameStatus.map((file) => file.path),
    expected,
  );
});

test("GitService.review enforces bounded concurrency, deterministic multi-batch budgets, symlink escape refusal, cache invalidation, and unborn repos", async (t) => {
  // 1. Multi-batch bounded concurrency + deterministic byte cap + warm-hit coalescing + modify/delete invalidation.
  const repository = await createRepository(t);
  const content = "row\n".repeat(100); // 400 bytes -> capacity 401
  const fileCount = 48;
  await Promise.all(
    Array.from({ length: fileCount }, (_, index) =>
      fs.writeFile(
        path.join(repository, `item-${String(index).padStart(3, "0")}.txt`),
        content,
        "utf8",
      ),
    ),
  );

  const metrics = await observeReviewReads(t);
  // Budget fits exactly 20 files (20 * 401 = 8_020), spanning across the 16-file batch boundary.
  const budgeted = new GitService({ cacheTtlMs: 0, reviewStatsMaxBytes: 8_020 });
  const firstBudgeted = await budgeted.review(repository);
  assert.equal(firstBudgeted.files.length, fileCount);
  assert.equal(firstBudgeted.summary.additions, 2_000);
  assert.equal(firstBudgeted.summary.unavailableStats, fileCount - 20);
  assert.equal(metrics.bytes, 8_000);
  assert.ok(metrics.peak >= 1 && metrics.peak <= 16);
  // Deterministic path order: exactly item-000 .. item-019 got stats; item-020+ stayed unavailable.
  for (let index = 0; index < fileCount; index += 1) {
    const file = firstBudgeted.files[index]!;
    assert.equal(file.path, `item-${String(index).padStart(3, "0")}.txt`);
    assert.equal(file.additions, index < 20 ? 100 : undefined);
  }

  // Unbounded budget reads all 48 files while capping peak concurrent reads at <= 16,
  // and warm review reuses cached counts with zero FileHandle.read calls.
  metrics.peak = 0;
  metrics.bytes = 0;
  metrics.calls = 0;
  const full = new GitService({ cacheTtlMs: 0 });
  const coldFull = await full.review(repository);
  assert.equal(coldFull.summary.additions, fileCount * 100);
  assert.equal(coldFull.summary.unavailableStats, 0);
  assert.ok(
    metrics.peak >= 1 && metrics.peak <= 16,
    `expected bounded concurrency <= 16 for ${fileCount} files, got ${metrics.peak}`,
  );
  assert.equal(metrics.bytes, fileCount * 400);

  metrics.bytes = 0;
  metrics.calls = 0;
  const warmFull = await full.review(repository);
  assert.equal(warmFull.summary.additions, fileCount * 100);
  assert.equal(warmFull.commit.snapshot, coldFull.commit.snapshot);
  assert.equal(metrics.calls, 0, "warm review must not re-read cached untracked files");

  // Modifying and deleting untracked files invalidates only affected entries and updates snapshot.
  await fs.writeFile(path.join(repository, "item-005.txt"), "one\ntwo\nthree\n", "utf8");
  await fs.unlink(path.join(repository, "item-047.txt"));
  const afterEdit = await full.review(repository);
  assert.equal(afterEdit.files.length, fileCount - 1);
  assert.equal(afterEdit.files.find((file) => file.path === "item-005.txt")?.additions, 3);
  assert.equal(
    afterEdit.files.find((file) => file.path === "item-047.txt"),
    undefined,
  );
  assert.notEqual(afterEdit.commit.snapshot, warmFull.commit.snapshot);

  // 2. Symlink escape refusal: untracked symlink pointing outside repo never leaks target file line counts.
  const outsideDir = await temporaryDirectory(t);
  const secretFile = path.join(outsideDir, "secret.txt");
  await fs.writeFile(secretFile, "secret\n".repeat(50), "utf8");
  await fs.symlink(secretFile, path.join(repository, "escape-link.txt"));
  const symlinkReview = await full.review(repository);
  const linkEntry = symlinkReview.files.find((file) => file.path === "escape-link.txt");
  assert.equal(
    linkEntry?.additions,
    1,
    "untracked symlink must count only the symlink target path, never external target contents",
  );

  // 3. Unborn repository (no HEAD): staged + untracked files counted accurately on both cold and warm passes.
  const unbornRoot = await temporaryDirectory(t);
  const unbornRepo = path.join(unbornRoot, "unborn-batch");
  await fs.mkdir(unbornRepo);
  await git(unbornRepo, ["init", "--initial-branch=main"]);
  await fs.writeFile(path.join(unbornRepo, "staged.txt"), "a\nb\n", "utf8");
  await git(unbornRepo, ["add", "staged.txt"]);
  await fs.writeFile(path.join(unbornRepo, "untracked.txt"), "x\ny\nz\n", "utf8");
  const unbornService = new GitService({ cacheTtlMs: 0 });
  const unbornCold = await unbornService.review(unbornRepo);
  assert.equal(unbornCold.summary.fileCount, 2);
  assert.equal(unbornCold.summary.additions, 5);
  assert.equal(unbornCold.summary.unavailableStats, 0);
  const unbornWarm = await unbornService.review(unbornRepo);
  assert.equal(unbornWarm.summary.additions, 5);
  assert.equal(unbornWarm.commit.snapshot, unbornCold.commit.snapshot);
});
