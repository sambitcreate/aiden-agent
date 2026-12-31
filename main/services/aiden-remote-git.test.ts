import {
  InsufficientDiskSpaceError,
  WorktreeCapacityUnavailableError,
} from "./managed-worktree-capacity.js";
import { ManagedWorktreeProcessActiveError } from "./managed-worktree-cleanup-errors.js";
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import * as fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import test from "node:test";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import { AidenRemoteGitService } from "./aiden-remote-git.js";
import { AidenRemoteWorkspaceOwnerRegistry } from "./aiden-remote-workspace-owners.js";
import {
  gitBranches,
  gitCheckout,
  gitCommit,
  gitCompare,
  gitComparisonDiff,
  gitCreateBranch,
  gitDiff,
  gitPush,
  gitPushCapability,
  gitReview,
  gitWorktrees,
} from "./git.js";
import type { Workspace } from "./types.js";
import { createWorkspaceEnvironmentApplicationService } from "./workspace-environment-application-service.js";
import { workspaceRevision } from "./aiden-remote-workspaces.js";
import { WorkspaceMutationGate } from "./workspace-mutation-gate.js";
import { WorkspaceOperationRegistry } from "./workspace-operation-registry.js";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";

const runFile = promisify(execFile);

async function git(cwd: string, ...args: string[]): Promise<string> {
  const result = await runFile("/usr/bin/git", args, { cwd, encoding: "utf8" });
  return result.stdout.trim();
}

test("remote Git keeps paths and snapshot internals on the Mac and safely completes reviewed mutations", async () => {
  const temporary = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-remote-git-"));
  const repository = path.join(temporary, "repository");
  const bare = path.join(temporary, "remote.git");
  await fs.mkdir(repository);
  await git(repository, "init", "-b", "main");
  await git(repository, "config", "user.email", "aiden@example.test");
  await git(repository, "config", "user.name", "Aiden Test");
  await fs.writeFile(path.join(repository, "App.swift"), "let value = 1\n", "utf8");
  await git(repository, "add", "App.swift");
  await git(repository, "commit", "-m", "Initial");
  await runFile("/usr/bin/git", ["init", "--bare", bare], { encoding: "utf8" });
  await git(repository, "remote", "add", "origin", bare);
  await git(repository, "push", "-u", "origin", "main");

  const workspace: Workspace = {
    id: "workspace-1",
    name: "Project",
    folderPath: repository,
    permission: "ask",
    createdAt: 1,
    updatedAt: 2,
  };
  const application = createWorkspaceEnvironmentApplicationService({
    configStore: { getWorkspace: async (id) => (id === workspace.id ? workspace : undefined) },
    workspaceMutationGate: new WorkspaceMutationGate(),
    workspaceOperationRegistry: new WorkspaceOperationRegistry(),
    assertManagedWorktreeAdmission: async () => undefined,
    realpath: fs.realpath,
    stat: fs.stat,
  });
  const managedWorkspace: Workspace = {
    id: "workspace-managed",
    name: "Mobile Worktree",
    folderPath: path.join(temporary, "managed"),
    permission: "ask",
    managedWorktree: {
      repositoryPath: repository,
      worktreePath: path.join(temporary, "managed"),
      branch: "feature/worktree",
      worktreeGitDir: path.join(repository, ".git", "worktrees", "managed"),
      ownershipToken: "a".repeat(64),
      worktreeDevice: 1,
      worktreeInode: 2,
      createdFromHead: "b".repeat(40),
    },
    createdAt: 3,
    updatedAt: 4,
  };
  let createWorktreeCount = 0;
  let createFailure: Error | undefined;
  let deleteWorktreeCount = 0;
  let deleteFailure: Error | undefined;
  const service = new AidenRemoteGitService({
    application,
    owners: new AidenRemoteWorkspaceOwnerRegistry(),
    git: {
      review: gitReview,
      diff: gitDiff,
      branches: gitBranches,
      checkout: gitCheckout,
      createBranch: gitCreateBranch,
      commit: gitCommit,
      pushCapability: gitPushCapability,
      push: gitPush,
      compare: gitCompare,
      comparisonDiff: gitComparisonDiff,
      worktrees: gitWorktrees,
    },
    worktrees: {
      create: async (_owner, sourceId, branch, name) => {
        assert.equal(sourceId, workspace.id);
        assert.equal(branch, "feature/worktree");
        assert.equal(name, "Mobile Worktree");
        if (createFailure) throw createFailure;
        createWorktreeCount += 1;
        return managedWorkspace;
      },
      remove: async (_owner, id, validate) => {
        assert.equal(id, managedWorkspace.id);
        validate?.(managedWorkspace);
        if (deleteFailure) throw deleteFailure;
        deleteWorktreeCount += 1;
        return { branchDeleted: true };
      },
    },
    listWorkspaces: async () => [workspace],
    persistIdempotency: async () => undefined,
  });

  try {
    await fs.writeFile(path.join(repository, "App.swift"), "let value = 2\n", "utf8");
    const review = await service.review("device-1", workspace.id);
    assert.equal(review.status, "snapshot");
    assert.equal(review.result?.kind, "review");
    if (review.result?.kind !== "review" || !review.snapshotId) throw new Error("missing review");
    const changed = review.result.files.find((file) => file.displayPath === "App.swift");
    assert.ok(changed);
    assert.match(changed.id, /^file_[A-Za-z0-9_-]{43}$/u);
    assert.equal(JSON.stringify(review).includes(repository), false);

    const diff = await service.diff("device-1", workspace.id, {
      snapshotId: review.snapshotId,
      fileId: changed.id,
    });
    assert.equal(diff.result?.kind, "diff");
    if (diff.result?.kind !== "diff") throw new Error("missing diff");
    assert.match(diff.result.diff, /value = 2/u);
    assert.equal(diff.result.diff.includes(repository), false);

    await assert.rejects(
      () =>
        service.diff("device-2", workspace.id, {
          snapshotId: review.snapshotId,
          fileId: changed.id,
        }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "handle_wrong_device",
    );
    await assert.rejects(
      () =>
        service.commit("device-1", workspace.id, "commit-key-remote-0001", {
          snapshotId: review.snapshotId,
          message: "Update value",
          scope: "all-reviewed",
          confirmedForeground: false,
        }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError &&
        error.code === "permission_confirmation_required",
    );

    const commitInput = {
      snapshotId: review.snapshotId,
      message: "Update value",
      scope: "all-reviewed",
      confirmedForeground: true,
    };
    const committed = await service.commit(
      "device-1",
      workspace.id,
      "commit-key-remote-0002",
      commitInput,
    );
    const replayed = await service.commit(
      "device-1",
      workspace.id,
      "commit-key-remote-0002",
      commitInput,
    );
    assert.deepEqual(replayed, committed);
    assert.equal(await git(repository, "rev-list", "--count", "HEAD"), "2");

    const branchSnapshot = await service.branches("device-1", workspace.id);
    assert.ok(branchSnapshot.snapshotId);
    assert.equal(
      branchSnapshot.result?.kind === "branches" ? branchSnapshot.result.unborn : "missing",
      undefined,
    );
    const created = await service.createBranch("device-1", workspace.id, "branch-key-remote-0001", {
      name: "feature/mobile",
      startPoint: "main",
      confirmedForeground: true,
    });
    assert.equal(created.status, "succeeded");
    assert.equal(await git(repository, "branch", "--show-current"), "feature/mobile");
    await assert.rejects(
      () =>
        service.checkout("device-1", workspace.id, "checkout-key-remote-1", {
          branch: "main",
          snapshotId: branchSnapshot.snapshotId,
          confirmedForeground: true,
        }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "operation_stale",
    );
    const freshBranches = await service.branches("device-1", workspace.id);
    await service.checkout("device-1", workspace.id, "checkout-key-remote-2", {
      branch: "main",
      snapshotId: freshBranches.snapshotId,
      confirmedForeground: true,
    });
    assert.equal(await git(repository, "branch", "--show-current"), "main");

    const pushCapability = await service.pushCapability("device-1", workspace.id);
    assert.equal(pushCapability.result?.kind, "push-capability");
    if (pushCapability.result?.kind !== "push-capability" || !pushCapability.snapshotId) {
      throw new Error("missing push capability");
    }
    assert.equal(pushCapability.result.allowed, true);
    const pushed = await service.push("device-1", workspace.id, "push-key-remote-000001", {
      snapshotId: pushCapability.snapshotId,
      remote: pushCapability.result.remote,
      branch: pushCapability.result.branch,
      confirmedForeground: true,
    });
    assert.equal(pushed.status, "succeeded");
    assert.equal(
      await git(repository, "rev-parse", "HEAD"),
      await git(repository, "rev-parse", "origin/main"),
    );

    await assert.rejects(
      () =>
        service.createWorktree("device-1", workspace.id, "worktree-key-remote-0001", {
          branch: "feature/worktree",
          name: "Mobile Worktree",
          confirmedForeground: false,
        }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError &&
        error.code === "permission_confirmation_required",
    );
    const createInput = {
      branch: "feature/worktree",
      name: "Mobile Worktree",
      confirmedForeground: true,
    };
    for (const [index, failure] of [
      new WorktreeCapacityUnavailableError(),
      new InsufficientDiskSpaceError({
        availableBytes: 1,
        requiredBytes: 100,
        reserveBytes: 10,
        estimatedBytes: 90,
      }),
    ].entries()) {
      createFailure = failure;
      await assert.rejects(
        service.createWorktree(
          "device-1",
          workspace.id,
          `capacity-denied-000${index}`,
          createInput,
        ),
        (error: unknown) =>
          error instanceof AidenRemoteServiceError &&
          error.code === "git_capability_denied" &&
          /disk/i.test(error.message),
      );
    }
    createFailure = undefined;
    const worktreeCreated = await service.createWorktree(
      "device-1",
      workspace.id,
      "worktree-key-remote-0002",
      createInput,
    );
    const worktreeReplay = await service.createWorktree(
      "device-1",
      workspace.id,
      "worktree-key-remote-0002",
      createInput,
    );
    assert.deepEqual(worktreeReplay, worktreeCreated);
    assert.equal(createWorktreeCount, 1);

    await assert.rejects(
      () =>
        service.deleteManagedWorktree(
          "device-1",
          managedWorkspace.id,
          "rev_wrong",
          "worktree-delete-key-0001",
          { confirmedForeground: true },
        ),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "revision_conflict",
    );
    deleteFailure = new ManagedWorktreeProcessActiveError();
    await assert.rejects(
      () =>
        service.deleteManagedWorktree(
          "device-1",
          managedWorkspace.id,
          workspaceRevision(managedWorkspace),
          "worktree-delete-key-busy-0001",
          { confirmedForeground: true },
        ),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError &&
        error.code === "git_capability_denied" &&
        error.status === 409 &&
        /terminal process is still exiting/u.test(error.message),
    );
    assert.equal(deleteWorktreeCount, 0);
    deleteFailure = undefined;
    const deleted = await service.deleteManagedWorktree(
      "device-1",
      managedWorkspace.id,
      workspaceRevision(managedWorkspace),
      "worktree-delete-key-busy-0001",
      { confirmedForeground: true },
    );
    assert.equal(deleted.result?.kind, "mutation");
    assert.deepEqual(
      await service.deleteManagedWorktree(
        "device-1",
        managedWorkspace.id,
        workspaceRevision(managedWorkspace),
        "worktree-delete-key-busy-0001",
        { confirmedForeground: true },
      ),
      deleted,
    );
    assert.equal(deleteWorktreeCount, 1);

    const worktrees = await service.worktrees("device-1", workspace.id);
    assert.equal(worktrees.result?.kind, "worktrees");
    if (worktrees.result?.kind !== "worktrees") throw new Error("missing worktrees");
    assert.deepEqual(
      worktrees.result.worktrees.map((entry) => entry.id),
      [workspace.id],
    );
    assert.equal(JSON.stringify(worktrees).includes(repository), false);
  } finally {
    await fs.rm(temporary, { recursive: true, force: true });
  }
});

test("a changed filename that cannot be projected is omitted instead of failing Git review and comparison", async (t) => {
  const repository = await fs.realpath(
    await fs.mkdtemp(path.join(os.tmpdir(), "aiden-remote-git-names-")),
  );
  t.after(() => fs.rm(repository, { recursive: true, force: true }));
  await git(repository, "init", "-b", "main");
  await git(repository, "config", "user.email", "aiden@example.test");
  await git(repository, "config", "user.name", "Aiden Test");
  await fs.writeFile(path.join(repository, "ok.txt"), "one\n", "utf8");
  await git(repository, "add", "ok.txt");
  await git(repository, "commit", "-m", "Initial");
  await git(repository, "switch", "-c", "feature");
  // Tabs are legal in macOS and Linux file names.
  await fs.writeFile(path.join(repository, "notes\tdraft.md"), "draft\n", "utf8");
  await fs.writeFile(path.join(repository, "ok.txt"), "two\n", "utf8");
  await git(repository, "add", "-A");
  await git(repository, "commit", "-m", "Feature");
  await fs.writeFile(path.join(repository, "more\tnotes.md"), "more\n", "utf8");
  await fs.writeFile(path.join(repository, "ok.txt"), "three\n", "utf8");

  const workspace: Workspace = {
    id: "workspace-names",
    name: "Names",
    folderPath: repository,
    permission: "ask",
    createdAt: 1,
    updatedAt: 2,
  };
  const service = new AidenRemoteGitService({
    application: createWorkspaceEnvironmentApplicationService({
      configStore: { getWorkspace: async (id) => (id === workspace.id ? workspace : undefined) },
      workspaceMutationGate: new WorkspaceMutationGate(),
      workspaceOperationRegistry: new WorkspaceOperationRegistry(),
      assertManagedWorktreeAdmission: async () => undefined,
      realpath: fs.realpath,
      stat: fs.stat,
    }),
    owners: new AidenRemoteWorkspaceOwnerRegistry(),
    git: {
      review: gitReview,
      diff: gitDiff,
      branches: gitBranches,
      checkout: gitCheckout,
      createBranch: gitCreateBranch,
      commit: gitCommit,
      pushCapability: gitPushCapability,
      push: gitPush,
      compare: gitCompare,
      comparisonDiff: gitComparisonDiff,
      worktrees: gitWorktrees,
    },
    listWorkspaces: async () => [workspace],
  });

  const review = await service.review("device-1", workspace.id);
  if (review.result?.kind !== "review" || !review.snapshotId) throw new Error("missing review");
  assert.deepEqual(
    review.result.files.map((file) => file.displayPath),
    ["ok.txt"],
  );
  assert.equal(review.result.uncommitted, 2, "the omitted change still counts as uncommitted");
  const diff = await service.diff("device-1", workspace.id, {
    snapshotId: review.snapshotId,
    fileId: review.result.files[0]!.id,
  });
  assert.match(diff.result?.kind === "diff" ? diff.result.diff : "", /\+three/u);
  // Committing "all reviewed" would include the change the device never showed.
  assert.equal(review.capability?.allowed, false);
  const head = await git(repository, "rev-parse", "HEAD");
  for (const scope of ["all-reviewed", "staged-reviewed"]) {
    await assert.rejects(
      service.commit("device-1", workspace.id, `commit-key-names-${scope}`, {
        snapshotId: review.snapshotId,
        message: "Hidden",
        scope,
        confirmedForeground: true,
      }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "git_capability_denied",
    );
  }
  assert.equal(await git(repository, "rev-parse", "HEAD"), head);

  const comparison = await service.compare("device-1", workspace.id, {
    baseRef: "refs/heads/main",
  });
  if (comparison.result?.kind !== "comparison") throw new Error("missing comparison");
  assert.deepEqual(
    comparison.result.files.map((file) => file.displayPath),
    ["ok.txt"],
  );
  const comparisonDiff = await service.comparisonDiff("device-1", workspace.id, {
    comparisonId: comparison.result.comparisonId,
    fileId: comparison.result.files[0]!.id,
  });
  assert.match(comparisonDiff.result?.kind === "diff" ? comparisonDiff.result.diff : "", /\+two/u);
});

test("a repository with no commits says so in its branch list", async (t) => {
  const repository = await temporaryDirectory(t, "aiden-remote-git-unborn-");
  await git(repository, "init", "-b", "main");
  await git(repository, "config", "user.email", "aiden@example.test");
  await git(repository, "config", "user.name", "Aiden Test");

  const workspace: Workspace = {
    id: "workspace-unborn",
    name: "Fresh",
    folderPath: repository,
    permission: "ask",
    createdAt: 1,
    updatedAt: 2,
  };
  const service = new AidenRemoteGitService({
    application: createWorkspaceEnvironmentApplicationService({
      configStore: { getWorkspace: async (id) => (id === workspace.id ? workspace : undefined) },
      workspaceMutationGate: new WorkspaceMutationGate(),
      workspaceOperationRegistry: new WorkspaceOperationRegistry(),
      assertManagedWorktreeAdmission: async () => undefined,
      realpath: fs.realpath,
      stat: fs.stat,
    }),
    owners: new AidenRemoteWorkspaceOwnerRegistry(),
    git: {
      review: gitReview,
      diff: gitDiff,
      branches: gitBranches,
      checkout: gitCheckout,
      createBranch: gitCreateBranch,
      commit: gitCommit,
      pushCapability: gitPushCapability,
      push: gitPush,
      compare: gitCompare,
      comparisonDiff: gitComparisonDiff,
      worktrees: gitWorktrees,
    },
    listWorkspaces: async () => [workspace],
  });

  const fresh = await service.branches("device-1", workspace.id);
  if (fresh.result?.kind !== "branches") throw new Error("missing branches");
  assert.equal(
    fresh.result.unborn,
    true,
    "a phone must not offer a worktree from a repository with nothing to branch from",
  );
  assert.deepEqual(
    fresh.result.branches,
    ["main"],
    "Git still names the branch the first commit will create",
  );
});

function createStubRemoteGitService(overrides: {
  patch?: string;
  patchTruncated?: boolean;
  reviewFiles?: Array<{
    path: string;
    status: "added" | "modified" | "deleted" | "renamed" | "untracked" | "conflicted";
    staged: boolean;
  }>;
  branches?: string[];
  currentBranch?: string;
}): AidenRemoteGitService {
  const folderPath = "/tmp/stub-repo";
  const files = (
    overrides.reviewFiles ?? [{ path: "src/app.ts", status: "modified" as const, staged: false }]
  ).map((file) => ({ ...file, unstaged: !file.staged }));
  const summary = {
    fileCount: files.length,
    additions: 1,
    deletions: 0,
    unavailableStats: 0,
    stagedFiles: files.filter((file) => file.staged).length,
    unstagedFiles: files.filter((file) => file.unstaged).length,
    conflictedFiles: 0,
  };
  const workspace: Workspace = {
    id: "workspace-stub",
    name: "Stub",
    folderPath,
    permission: "ask",
    createdAt: 1,
    updatedAt: 2,
  };
  return new AidenRemoteGitService({
    application: {
      resolve: async () => ({ folderPath, workspace }),
      run: async (_owner, _workspaceId, operation) =>
        operation({ folderPath, workspace }, new AbortController().signal),
    },
    owners: new AidenRemoteWorkspaceOwnerRegistry(),
    git: {
      review: async () => ({
        isRepo: true,
        branch: overrides.currentBranch ?? "main",
        summary,
        commit: {
          allowed: true,
          snapshot: "snap_stub",
          snapshotComplete: true,
          repositoryRoot: true,
        },
        files,
      }),
      diff: async () => ({
        path: files[0]?.path ?? "src/app.ts",
        patch: overrides.patch ?? "",
        truncated: overrides.patchTruncated ?? false,
      }),
      branches: async () => ({
        isRepo: true,
        current: overrides.currentBranch ?? "main",
        branches: overrides.branches ?? ["main"],
        remoteBranches: [],
        uncommitted: 0,
      }),
      checkout: async () => undefined,
      createBranch: async () => undefined,
      commit: async () => ({ commit: "a".repeat(40), branch: "main", subject: "ok" }),
      pushCapability: async () => ({
        allowed: false,
        remotes: [],
        remoteIdentities: {},
        ahead: 0,
        behind: 0,
        repositoryRoot: true,
        remoteState: "local-ref",
      }),
      push: async () => ({ branch: "main", commit: "a".repeat(40), remote: "origin" }),
      compare: async () => ({
        targetRef: "refs/heads/main",
        targetLabel: "main",
        currentBranch: "feature",
        expectedHead: "a".repeat(40),
        expectedTarget: "b".repeat(40),
        mergeBase: "c".repeat(40),
        ahead: 1,
        behind: 0,
        summary,
        snapshot: "snap_compare",
        remoteState: "local-ref",
        files,
      }),
      comparisonDiff: async () => ({
        path: files[0]?.path ?? "src/app.ts",
        patch: overrides.patch ?? "",
        truncated: overrides.patchTruncated ?? false,
      }),
      worktrees: async () => [],
    },
    listWorkspaces: async () => [workspace],
  });
}

test("diff and comparisonDiff truncate at 2,000,000 Unicode code points without splitting surrogate pairs", async () => {
  const MAX_DIFF = 2_000_000;
  const asciiPrefix = "a".repeat(MAX_DIFF - 1);
  const asciiPrefix2 = "a".repeat(MAX_DIFF - 2);
  const cases: Array<{
    name: string;
    patch: string;
    upstreamTruncated?: boolean;
    expectedTail: string;
    expectedLength: number;
    expectedTruncated: boolean;
  }> = [
    {
      name: "empty patch",
      patch: "",
      expectedTail: "",
      expectedLength: 0,
      expectedTruncated: false,
    },
    {
      name: "upstream truncated short patch stays truncated",
      patch: "+short\n",
      upstreamTruncated: true,
      expectedTail: "+short\n",
      expectedLength: 7,
      expectedTruncated: true,
    },
    {
      name: "exact 2,000,000 ASCII code points fits without truncation",
      patch: `${asciiPrefix}Z`,
      expectedTail: "aaaZ",
      expectedLength: MAX_DIFF,
      expectedTruncated: false,
    },
    {
      name: "2,000,001 ASCII code points truncates to 2,000,000",
      patch: `${asciiPrefix}ZY`,
      expectedTail: "aaaZ",
      expectedLength: MAX_DIFF,
      expectedTruncated: true,
    },
    {
      name: "astral emoji at exact 2,000,000th code point fits despite 2,000,001 UTF-16 units",
      patch: `${asciiPrefix}🚀`,
      expectedTail: "aaa🚀",
      expectedLength: MAX_DIFF + 1,
      expectedTruncated: false,
    },
    {
      name: "astral emoji at 2,000,000th code point followed by ASCII keeps intact surrogate pair",
      patch: `${asciiPrefix}🚀z`,
      expectedTail: "aaa🚀",
      expectedLength: MAX_DIFF + 1,
      expectedTruncated: true,
    },
    {
      name: "CJK Extension B surrogate pair at exact boundary",
      patch: `${asciiPrefix}𠮷x`,
      expectedTail: "aaa𠮷",
      expectedLength: MAX_DIFF + 1,
      expectedTruncated: true,
    },
    {
      name: "lone high surrogate at boundary followed by BMP char truncates at 2,000,000 code units",
      patch: `${asciiPrefix}\uD83Dz`,
      expectedTail: "aaa\uD83D",
      expectedLength: MAX_DIFF,
      expectedTruncated: true,
    },
    {
      name: "lone low surrogate at boundary fits as one code point",
      patch: `${asciiPrefix}\uDE80z`,
      expectedTail: "aaa\uDE80",
      expectedLength: MAX_DIFF,
      expectedTruncated: true,
    },
    {
      name: "consecutive high surrogate plus valid pair fits at exact 2,000,000 code points",
      patch: `${asciiPrefix2}\uD83D\uD83D\uDE80`,
      expectedTail: "aa\uD83D🚀",
      expectedLength: MAX_DIFF + 1,
      expectedTruncated: false,
    },
    {
      name: "consecutive high surrogate plus valid pair truncates cleanly before trailing char",
      patch: `${asciiPrefix2}\uD83D\uD83D\uDE80!`,
      expectedTail: "aa\uD83D🚀",
      expectedLength: MAX_DIFF + 1,
      expectedTruncated: true,
    },
    {
      name: "reversed surrogates (low then high) at boundary",
      patch: `${asciiPrefix2}\uDE80\uD83Dz`,
      expectedTail: "aa\uDE80\uD83D",
      expectedLength: MAX_DIFF,
      expectedTruncated: true,
    },
  ];

  for (const scenario of cases) {
    const service = createStubRemoteGitService({
      patch: scenario.patch,
      patchTruncated: scenario.upstreamTruncated,
    });
    const review = await service.review("device-1", "workspace-stub");
    if (review.result?.kind !== "review" || !review.snapshotId) throw new Error("missing review");
    const diff = await service.diff("device-1", "workspace-stub", {
      snapshotId: review.snapshotId,
      fileId: review.result.files[0]!.id,
    });
    assert.equal(diff.result?.kind, "diff", scenario.name);
    if (diff.result?.kind !== "diff") throw new Error("missing diff");
    assert.equal(
      diff.result.truncated,
      scenario.expectedTruncated,
      `diff truncated: ${scenario.name}`,
    );
    assert.equal(diff.result.diff.length, scenario.expectedLength, `diff length: ${scenario.name}`);
    assert.equal(
      diff.result.diff.slice(-scenario.expectedTail.length || diff.result.diff.length),
      scenario.expectedTail,
      `diff tail: ${scenario.name}`,
    );

    const comparison = await service.compare("device-1", "workspace-stub", {
      baseRef: "refs/heads/main",
    });
    if (comparison.result?.kind !== "comparison") throw new Error("missing comparison");
    const cmpDiff = await service.comparisonDiff("device-1", "workspace-stub", {
      comparisonId: comparison.result.comparisonId,
      fileId: comparison.result.files[0]!.id,
    });
    assert.equal(cmpDiff.result?.kind, "diff", `comparisonDiff kind: ${scenario.name}`);
    if (cmpDiff.result?.kind !== "diff") throw new Error("missing comparisonDiff");
    assert.equal(
      cmpDiff.result.truncated,
      scenario.expectedTruncated,
      `comparisonDiff truncated: ${scenario.name}`,
    );
    assert.equal(
      cmpDiff.result.diff,
      diff.result.diff,
      `comparisonDiff matches diff: ${scenario.name}`,
    );
  }
});

test("branch projection, branch validation, and display path checks match code-point semantics", async () => {
  const safeStringInputs = [
    "",
    "main",
    "a".repeat(499),
    "a".repeat(500),
    "a".repeat(501),
    "日".repeat(505),
    `${"a".repeat(499)}🚀`,
    `${"a".repeat(499)}🚀z`,
    `${"a".repeat(499)}𠮷x`,
    "🚀".repeat(500),
    "🚀".repeat(501),
    `${"a".repeat(499)}\uD83Dz`,
    `${"a".repeat(499)}\uDE80z`,
    `${"a".repeat(498)}\uD83D\uD83D\uDE80x`,
    `${"a".repeat(498)}\uDE80\uD83Dx`,
    `${"a".repeat(495)}👨‍👩‍👧‍👦end`,
  ];

  const service = createStubRemoteGitService({
    branches: safeStringInputs,
    currentBranch: `${"b".repeat(499)}🚀extra`,
    reviewFiles: [
      { path: "docs/🚀-notes.md", status: "modified", staged: false },
      { path: "bad\u0000name.txt", status: "modified", staged: false },
      { path: "bad\u001fname.txt", status: "modified", staged: false },
      { path: "bad\u007fname.txt", status: "modified", staged: false },
      { path: "ok/日本語.ts", status: "added", staged: true },
    ],
  });

  const branches = await service.branches("device-1", "workspace-stub");
  if (branches.result?.kind !== "branches") throw new Error("missing branches");
  assert.equal(branches.result.current, [...("b".repeat(499) + "🚀extra")].slice(0, 500).join(""));
  for (let index = 0; index < safeStringInputs.length; index += 1) {
    assert.equal(
      branches.result.branches[index],
      [...safeStringInputs[index]!].slice(0, 500).join(""),
      `safeString mismatch at index ${index}`,
    );
  }

  const review = await service.review("device-1", "workspace-stub");
  if (review.result?.kind !== "review") throw new Error("missing review");
  assert.deepEqual(
    review.result.files.map((file) => file.displayPath),
    ["docs/🚀-notes.md", "ok/日本語.ts"],
  );

  // createBranch validates `name` with boundedString(name, 200) before requiring foreground confirmation.
  const boundedCases = [
    "",
    "a".repeat(200),
    "a".repeat(201),
    "🚀".repeat(200),
    "🚀".repeat(201),
    `${"a".repeat(199)}🚀`,
    `${"a".repeat(199)}🚀x`,
    `${"a".repeat(199)}\uD83D`,
    `${"a".repeat(199)}\uD83Dx`,
    "x".repeat(5_000),
  ];
  for (const name of boundedCases) {
    const expectedAccepted = name.length > 0 && [...name].length <= 200;
    await assert.rejects(
      () =>
        service.createBranch("device-1", "workspace-stub", "branch-bound-key-0001", {
          name,
          startPoint: "main",
          confirmedForeground: false,
        }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError &&
        error.code === (expectedAccepted ? "permission_confirmation_required" : "invalid_request"),
      `boundedString mismatch for length=${name.length}`,
    );
  }
});

test("large 2 MiB and 3 MiB high-frequency diffs complete without stalling", async () => {
  const line = "+const exampleLine = 'benchmark git diff content for remote review';\n";
  const patch2M = line.repeat(Math.ceil(2_000_000 / line.length)).slice(0, 2_000_000);
  const patch3M = line.repeat(Math.ceil(3_000_000 / line.length)).slice(0, 3_000_000);

  for (const [label, patch, expectedTruncated] of [
    ["2M fit", patch2M, false],
    ["3M truncated", patch3M, true],
  ] as const) {
    const service = createStubRemoteGitService({ patch });
    const review = await service.review("device-1", "workspace-stub");
    if (review.result?.kind !== "review" || !review.snapshotId) throw new Error("missing review");
    const fileId = review.result.files[0]!.id;

    const start = performance.now();
    for (let i = 0; i < 25; i += 1) {
      const diff = await service.diff("device-1", "workspace-stub", {
        snapshotId: review.snapshotId,
        fileId,
      });
      if (diff.result?.kind !== "diff") throw new Error("missing diff");
      assert.equal(diff.result.truncated, expectedTruncated, label);
      assert.equal(diff.result.diff.length, 2_000_000, label);
    }
    const elapsedMs = performance.now() - start;
    // Previously 25 calls of a 2M-3M diff blocked for 18s-75s; with O(1) fast path it finishes in milliseconds.
    assert.ok(
      elapsedMs < 2_000,
      `expected 25 ${label} diff calls to complete well under 2s, took ${elapsedMs.toFixed(1)}ms`,
    );
  }
});
