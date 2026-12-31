import assert from "node:assert/strict";
import test from "node:test";
import type { Workspace } from "./types.js";
import {
  AidenRemoteWorkspaceGitCache,
  type AidenRemoteWorkspaceGitRead,
} from "./aiden-remote-workspace-git-cache.js";
import {
  AidenRemoteWorkspaceService,
  projectAidenRemoteWorkspace,
} from "./aiden-remote-workspaces.js";
import {
  createWorkspaceApplicationService,
  type WorkspaceApplicationDependencies,
} from "./workspace-application-service.js";
import { WorkspaceMutationGate } from "./workspace-mutation-gate.js";
import { WorkspaceOperationRegistry } from "./workspace-operation-registry.js";
import { workspaceApprovalPolicy } from "../../renderer/shared/approval-mode.js";
import {
  AidenIdempotencyLedger,
  type AidenIdempotencySnapshot,
} from "./aiden-remote-operation-contract.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";

function workspace(overrides: Partial<Workspace> = {}): Workspace {
  return {
    id: "workspace-1",
    name: "Workspace",
    permission: "ask",
    createdAt: 1_000,
    updatedAt: 2_000,
    ...overrides,
  };
}

function fixture(
  initial: Workspace[] = [workspace()],
  options: {
    idempotency?: AidenIdempotencyLedger;
    persistIdempotency?: (snapshot: AidenIdempotencySnapshot) => Promise<void>;
    gitSummaries?: AidenRemoteWorkspaceGitCache;
    clone?: NonNullable<ConstructorParameters<typeof AidenRemoteWorkspaceService>[0]["clone"]>;
    onConsumeSelection?: () => void;
  } = {},
) {
  const { clone, onConsumeSelection, ...serviceOptions } = options;
  let workspaces = initial.map((value) => structuredClone(value));
  let createCalls = 0;
  let notifications = 0;
  const service = new AidenRemoteWorkspaceService({
    application: {
      list: async () => structuredClone(workspaces),
      get: async (id: string) =>
        structuredClone(workspaces.find((value) => value.id === id) ?? null),
      create: async (input: unknown) => {
        createCalls += 1;
        const value = workspace({
          id: `workspace-${createCalls + 1}`,
          name: (input as { name: string }).name,
        });
        workspaces.push(value);
        return structuredClone(value);
      },
      createScratch: async () => {
        createCalls += 1;
        const value = workspace({
          id: `workspace-${createCalls + 1}`,
          name: "Scratch",
          folderPath: "/private/scratch",
        });
        workspaces.push(value);
        return structuredClone(value);
      },
      createFromFolder: async (
        folderPath: string,
        name?: string,
        options?: {
          assertCurrent?: (identity: {
            canonicalPath: string;
            filesystemDevice: string;
            filesystemInode: string;
          }) => Promise<void> | void;
        },
      ) => {
        await options?.assertCurrent?.({
          canonicalPath: folderPath,
          filesystemDevice: "1",
          filesystemInode: "2",
        });
        createCalls += 1;
        const value = workspace({
          id: `workspace-${createCalls + 1}`,
          name: name ?? "Selected",
          folderPath,
        });
        workspaces.push(value);
        return structuredClone(value);
      },
      update: async (id: string, patch: unknown) => {
        const index = workspaces.findIndex((value) => value.id === id);
        if (index < 0) throw new Error("missing");
        workspaces[index] = {
          ...workspaces[index]!,
          ...(patch as Partial<Workspace>),
          updatedAt: workspaces[index]!.updatedAt + 1,
        };
        return structuredClone(workspaces[index]!);
      },
      remove: async (id: string) => {
        const existing = workspaces.find((value) => value.id === id);
        if (existing?.managedWorktree)
          throw new Error("Delete worktree through the managed worktree workflow.");
        workspaces = workspaces.filter((value) => value.id !== id);
      },
    },
    browser: {
      consumeSelection: async () => {
        onConsumeSelection?.();
        return {
          instanceId: "instance-1",
          deviceId: "device-1",
          rootId: "root-1",
          policyRevision: "policy-1",
          canonicalRootPath: "/approved",
          canonicalPath: "/approved/Selected",
          filesystemDevice: "1",
          filesystemInode: "2",
          expiresAt: 60_000,
          kind: "directory" as const,
        };
      },
      revalidateConsumedSelection: async (_deviceId, claims) => claims,
    },
    ...serviceOptions,
    ...(clone ? { clone } : {}),
    notifyChanged: () => {
      notifications += 1;
    },
  });
  return {
    service,
    createCalls: () => createCalls,
    notifications: () => notifications,
  };
}

test("workspace projections omit local paths and internal managed-worktree identity", () => {
  const projected = projectAidenRemoteWorkspace(
    workspace({
      folderPath: "/private/repository/worktree",
      managedWorktree: {
        repositoryPath: "/private/repository",
        worktreePath: "/private/repository/worktree",
        branch: "feature/mobile",
        worktreeGitDir: "/private/repository/.git/worktrees/mobile",
        ownershipToken: "secret-token",
        createdFromHead: "abc123",
      },
    }),
  );
  const serialized = JSON.stringify(projected);
  assert.equal(projected.hasFolder, true);
  assert.equal(projected.isManagedWorktree, true);
  assert.equal(projected.branchName, "feature/mobile");
  assert.equal(projected.repositoryName, "repository");
  assert.equal(serialized.includes("/private/"), false);
  assert.equal(serialized.includes("secret-token"), false);
  assert.match(projected.revision, /^rev_[A-Za-z0-9_-]{43}$/u);
});

test("a hidden No workspace folder is marked for phones and ordinary workspaces are not (revision 51)", () => {
  const hidden = projectAidenRemoteWorkspace(
    workspace({
      name: "No workspace",
      folderPath: "/private/app-data/chat-folders/quiet-otter",
      noWorkspace: true,
    }),
  );
  assert.equal(hidden.noWorkspace, true);
  assert.equal(hidden.hasFolder, true);
  assert.equal(JSON.stringify(hidden).includes("/private/"), false);
  assert.equal(
    "noWorkspace" in projectAidenRemoteWorkspace(workspace({ folderPath: "/code/project" })),
    false,
  );
});

/** A Git summary cache whose background reads the test answers by hand. */
function manualGit() {
  const reads: Array<{
    folder: string;
    resolve: (read: AidenRemoteWorkspaceGitRead) => void;
    reject: (error: unknown) => void;
  }> = [];
  const gitSummaries = new AidenRemoteWorkspaceGitCache({
    read: (folder) =>
      new Promise((resolve, reject) => {
        reads.push({ folder, resolve, reject });
      }),
    now: () => 0,
    schedule: () => () => undefined,
  });
  const answer = (folder: string, outcome: AidenRemoteWorkspaceGitRead | Error) => {
    const index = reads.findIndex((value) => value.folder === folder);
    assert.ok(index >= 0, `no read of ${folder}`);
    const [read] = reads.splice(index, 1);
    if (outcome instanceof Error) read!.reject(outcome);
    else read!.resolve(outcome);
  };
  return { gitSummaries, reads, answer };
}

const settleReads = () => new Promise<void>((resolve) => setImmediate(resolve));

test("workspace reads answer without waiting on Git, and carry the summary once a background read finishes", async () => {
  const git = manualGit();
  const { service } = fixture(
    [
      workspace({ id: "repo", folderPath: "/private/code/repo" }),
      workspace({ id: "plain", folderPath: "/private/notes" }),
      workspace({ id: "folderless" }),
      workspace({
        id: "hidden",
        folderPath: "/private/app-data/chat-folders/otter",
        noWorkspace: true,
      }),
      workspace({ id: "broken", folderPath: "/private/broken" }),
    ],
    { gitSummaries: git.gitSummaries },
  );

  // No read has answered, so the first list has no summaries; it does not wait for them.
  const first = await service.list();
  assert.equal(
    first.workspaces.some((value) => "git" in value),
    false,
  );
  // Only folders that belong to a workspace a person sees are read.
  assert.deepEqual(git.reads.map((value) => value.folder).sort(), [
    "/private/broken",
    "/private/code/repo",
    "/private/notes",
  ]);

  git.answer("/private/code/repo", {
    root: "/private/code/repo",
    info: {
      isRepo: true,
      branch: "feature/mobile",
      uncommitted: 3,
      upstream: "origin/feature/mobile",
      defaultBranch: "main",
      hasRemote: true,
      ahead: 2,
      behind: 1,
    },
  });
  git.answer("/private/notes", { root: "/private/notes", info: { isRepo: false } });
  git.answer("/private/broken", new Error("fatal: /private/broken is not readable"));
  await settleReads();

  const { workspaces } = await service.list();
  const byId = new Map(workspaces.map((value) => [value.id, value]));
  assert.deepEqual(byId.get("repo")?.git, {
    isRepo: true,
    branch: "feature/mobile",
    uncommitted: 3,
  });
  assert.deepEqual(byId.get("plain")?.git, { isRepo: false });
  for (const id of ["folderless", "hidden", "broken"]) {
    assert.equal("git" in byId.get(id)!, false, `${id} has no Git summary`);
  }
  const serialized = JSON.stringify(workspaces);
  for (const leak of ["/private/", "origin/", "fatal"]) {
    assert.equal(serialized.includes(leak), false, `the list leaks ${leak}`);
  }
  // The summary is display data: it never moves a workspace's revision.
  const before = first.workspaces.find((value) => value.id === "repo")!;
  assert.equal(byId.get("repo")?.revision, before.revision);
  assert.deepEqual((await service.get("repo")).git, {
    isRepo: true,
    branch: "feature/mobile",
    uncommitted: 3,
  });
});

test("MCP's workspace list and workspace creation never start a Git read", async () => {
  const git = manualGit();
  const app = fixture([workspace({ id: "repo", folderPath: "/code/repo" })], {
    gitSummaries: git.gitSummaries,
  });

  const { workspaces } = await app.service.list({ git: false });
  assert.equal(workspaces.length, 1);
  assert.equal("git" in workspaces[0]!, false);
  assert.equal(git.reads.length, 0);

  const created = await app.service.create("device-1", "workspace-create-git-0001", {
    mode: "scratch",
  });
  assert.equal("git" in created, false, "a create answers before any Git read");
  assert.equal(git.reads.length, 0, "Git never runs inside the durable create");
});

test("a host without Git summaries lists workspaces as before", async () => {
  const { service } = fixture([workspace({ folderPath: "/code/project" })]);
  const { workspaces } = await service.list();
  assert.equal("git" in workspaces[0]!, false);
});

test("workspace creates are exact, idempotent per device, and notify Electron once", async () => {
  const app = fixture([]);
  const key = "workspace-create-key-0001";
  const first = await app.service.create("device-1", key, {
    mode: "folderless",
    name: "Remote Project",
  });
  const replay = await app.service.create("device-1", key, {
    mode: "folderless",
    name: "Remote Project",
  });
  assert.deepEqual(replay, first);
  assert.equal(app.createCalls(), 1);
  assert.equal(app.notifications(), 1);

  await assert.rejects(
    app.service.create("device-1", key, { mode: "scratch" }),
    (error: unknown) => (error as { code?: string }).code === "idempotency_conflict",
  );
  await app.service.create("device-2", key, { mode: "scratch" });
  assert.equal(app.createCalls(), 2);
});

test("workspace idempotency is persisted before mutation and replays after restart", async () => {
  let persisted: AidenIdempotencySnapshot | undefined;
  const states: string[] = [];
  const first = fixture([], {
    persistIdempotency: async (snapshot) => {
      persisted = structuredClone(snapshot);
      states.push(snapshot.entries[0]?.state ?? "missing");
    },
  });
  const key = "durable-create-key-0001";
  const created = await first.service.create("device-1", key, {
    mode: "folderless",
    name: "Durable",
  });
  assert.deepEqual(states, ["in_flight", "fulfilled"]);
  assert.equal(first.createCalls(), 1);
  assert.ok(persisted);

  const restarted = fixture([], {
    idempotency: new AidenIdempotencyLedger(persisted),
  });
  const replay = await restarted.service.create("device-1", key, {
    mode: "folderless",
    name: "Durable",
  });
  assert.deepEqual(replay, created);
  assert.equal(restarted.createCalls(), 0);
  assert.equal(restarted.notifications(), 0);
});

test("a request whose durable admission failed never ran, so the same key can still execute", async () => {
  let saves = 0;
  const app = fixture([], {
    persistIdempotency: async () => {
      saves += 1;
      if (saves === 1) throw new Error("disk full");
    },
  });
  const key = "durable-retry-key-0001";
  await assert.rejects(
    app.service.create("device-1", key, { mode: "folderless", name: "Retried" }),
    (error: unknown) => (error as { code?: string }).code === "internal_error",
  );
  assert.equal(app.createCalls(), 0);

  const created = await app.service.create("device-1", key, {
    mode: "folderless",
    name: "Retried",
  });
  assert.equal(created.name, "Retried");
  assert.equal(app.createCalls(), 1);
});

test("a replay answers from the ledger even while the disk refuses writes", async () => {
  let failSaves = false;
  const app = fixture([], {
    persistIdempotency: async () => {
      if (failSaves) throw new Error("disk full");
    },
  });
  const key = "durable-replay-key-0001";
  const created = await app.service.create("device-1", key, {
    mode: "folderless",
    name: "Replayed",
  });

  failSaves = true;
  const replay = await app.service.create("device-1", key, {
    mode: "folderless",
    name: "Replayed",
  });
  assert.deepEqual(replay, created);
  assert.equal(app.createCalls(), 1);
});

test("selected-folder creation consumes only a browser-issued path and never accepts raw paths", async () => {
  const app = fixture([]);
  const created = await app.service.create("device-1", "selected-folder-key-01", {
    mode: "selected-folder",
    selection: `sel_${"a".repeat(43)}`,
    name: "Chosen",
  });
  assert.equal(created.name, "Chosen");
  assert.equal(created.hasFolder, true);
  assert.equal(JSON.stringify(created).includes("/approved/"), false);
  await assert.rejects(
    app.service.create("device-1", "selected-folder-key-02", {
      mode: "selected-folder",
      selection: `sel_${"b".repeat(43)}`,
      folderPath: "/private/escape",
    }),
    (error: unknown) => (error as { code?: string }).code === "invalid_request",
  );
});

test("workspace update and removal require the exact current revision", async () => {
  const app = fixture();
  const current = await app.service.get("workspace-1");
  await assert.rejects(
    app.service.update("workspace-1", "rev_stale", {
      confirmedForeground: true,
      name: "Changed",
    }),
    (error: unknown) =>
      (error as { code?: string }).code === "revision_conflict" &&
      (error as { details?: { currentRevision?: string } }).details?.currentRevision ===
        current.revision,
  );
  const updated = await app.service.update("workspace-1", current.revision, {
    confirmedForeground: true,
    permission: "full",
    memoryEnabled: false,
  });
  assert.equal(updated.permission, "full");
  assert.equal(updated.memoryEnabled, false);
  assert.notEqual(updated.revision, current.revision);
  await app.service.remove("workspace-1", updated.revision);
  assert.equal(app.notifications(), 2);
  await assert.rejects(
    app.service.get("workspace-1"),
    (error: unknown) => (error as { code?: string }).code === "not_found",
  );
});

test("managed worktrees cannot be unregistered through generic workspace CRUD", async () => {
  const app = fixture([
    workspace({
      managedWorktree: {
        repositoryPath: "/repo",
        worktreePath: "/repo/worktree",
        branch: "feature",
        createdFromHead: "abc123",
      },
    }),
  ]);
  const current = await app.service.get("workspace-1");
  await assert.rejects(
    app.service.remove("workspace-1", current.revision),
    (error: unknown) => (error as { code?: string }).code === "workspace_unavailable",
  );
});

test("a phone sees the access tier that never reads narrower than what runs", () => {
  const tier = (fields: Partial<Workspace>, mode: "ask" | "auto" | "never") =>
    projectAidenRemoteWorkspace(workspace(fields), mode).permission;
  assert.equal(tier({}, "ask"), "ask");
  assert.equal(tier({}, "auto"), "full", "Auto can run consequential calls without a card");
  assert.equal(tier({}, "never"), "full");
  assert.equal(tier({ approvalMode: "never" }, "ask"), "full");
  assert.equal(tier({ approvalMode: "ask" }, "never"), "ask");
  assert.equal(
    tier({ approvalMode: "ask", macGrants: { shell: true } }, "ask"),
    "full",
    "commands run without a card",
  );
  assert.equal(tier({ permission: "full" }, "ask"), "full");
  assert.equal(tier({ permission: "none" }, "never"), "none");
  // The revision is the stored workspace's, whatever the mode.
  assert.equal(
    projectAidenRemoteWorkspace(workspace(), "auto").revision,
    projectAidenRemoteWorkspace(workspace(), "ask").revision,
  );
});

test("a phone choosing Ask on a customized workspace makes it Ask with nothing allowed", async () => {
  let stored: Workspace = workspace({
    folderPath: "/work/p",
    approvalMode: "never",
    macGrants: { shell: true, files: true },
  });
  const application = createWorkspaceApplicationService({
    configStore: {
      listWorkspaces: async () => [stored],
      getWorkspace: async () => stored,
      saveWorkspace: async (
        value: Workspace,
        guard?: (current: Workspace | undefined) => void | Promise<void>,
      ) => {
        await guard?.(stored);
        stored = { ...value, updatedAt: stored.updatedAt + 1 };
        return stored;
      },
      removeWorkspace: async () => undefined,
    },
    llmClient: { cancelWorkspaceAndSettle: async () => undefined },
    scheduleService: {
      cancelWorkspace: async () => undefined,
      resumeWorkspace: async () => undefined,
    },
    terminalService: { closeForWorkspace: () => undefined },
    workspaceMutationGate: new WorkspaceMutationGate(),
    workspaceOperationRegistry: new WorkspaceOperationRegistry(),
    createScratchWorkspaceDirectory: async () => ({ name: "Scratch", folderPath: "/tmp/scratch" }),
    realpath: async (value: string) => value,
    stat: async () => ({ isDirectory: () => true }),
    removeEmptyDirectory: async () => undefined,
    createId: () => "w-new",
    now: () => 1,
    logError: () => undefined,
  } as unknown as WorkspaceApplicationDependencies);
  const service = new AidenRemoteWorkspaceService({
    application,
    browser: {
      consumeSelection: async () => {
        throw new Error("unused");
      },
      revalidateConsumedSelection: async () => {
        throw new Error("unused");
      },
    },
    approvalMode: () => "auto",
  });
  const before = await service.get("workspace-1");
  assert.equal(before.permission, "full");
  const after = await service.update("workspace-1", before.revision, {
    confirmedForeground: true,
    permission: "ask",
  });
  assert.equal(after.permission, "ask");
  const policy = workspaceApprovalPolicy(stored, "auto");
  assert.equal(policy.mode, "ask");
  assert.equal(policy.macGrants.size, 0);
});

test("an already-aborted project clone does not consume the one-shot folder selection", async () => {
  let consumed = 0;
  let clones = 0;
  const f = fixture([], {
    onConsumeSelection: () => {
      consumed += 1;
    },
    clone: async () => {
      clones += 1;
      throw new Error("must not clone");
    },
  });
  await assert.rejects(
    f.service.create(
      "device-1",
      "clone-aborted-selection-key",
      {
        mode: "clone",
        selection: `sel_${"a".repeat(43)}`,
        url: "https://example.invalid/widget.git",
        files: [],
      },
      AbortSignal.abort(),
    ),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError &&
      error.code === "invalid_request" &&
      /Project clone was stopped/u.test(error.message),
  );
  assert.equal(consumed, 0);
  assert.equal(clones, 0);
});
