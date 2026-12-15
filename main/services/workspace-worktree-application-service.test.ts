import { MAX_PROVISIONED_BYTES } from "./managed-worktree-provisioner.js";
import { WorktreeCapacityUnavailableError } from "./managed-worktree-capacity.js";
import assert from "node:assert/strict";
import test from "node:test";
import { DesignGrantRegistry } from "./design-canvas/grants.js";
import { captureAnalyticsEvents } from "./analytics/test-support.js";
import type { Workspace } from "./types.js";
import { workspaceApprovalPolicy } from "../../renderer/shared/approval-mode.js";
import {
  createWorkspaceWorktreeApplicationService,
  type WorkspaceWorktreeApplicationDependencies,
} from "./workspace-worktree-application-service.js";
import { runWorktreeSetupHooks } from "./agent-surface-hooks.js";
import type { HookDispatcher, HookPayload, HookScope } from "./hooks/hook-types.js";

const owner = {
  isDestroyed: () => false,
  onInvalidated: () => () => undefined,
};

test("shared managed-worktree workflow preserves creation rollback gates and destructive deletion ordering", async (t) => {
  const sent = captureAnalyticsEvents(t);
  let failProvisioning = false;
  const events: string[] = [];
  const createAdmissions: Array<[string, number]> = [];
  const createReserves: Array<number | undefined> = [];
  const allocations: Array<[string, string, number]> = [];
  const source: Workspace = {
    id: "workspace-source",
    name: "Source",
    folderPath: "/canonical/source",
    permission: "ask",
    createdAt: 1,
    updatedAt: 2,
  };
  let managed: Workspace | undefined;
  let releaseTerminals: () => void = () => undefined;
  let jobsStillRunning = false;
  let terminalDrain: Promise<void> = Promise.resolve();
  let failGitDeletion = false;
  const signal = new AbortController().signal;
  const designGrants = new DesignGrantRegistry();
  const service = createWorkspaceWorktreeApplicationService({
    designGrants,
    environment: {
      resolve: async (id) =>
        id === source.id
          ? { folderPath: source.folderPath!, workspace: source }
          : managed
            ? { folderPath: managed.folderPath!, workspace: managed }
            : undefined,
      run: async (_owner, id, operation) => {
        assert.equal(id, source.id);
        return operation({ folderPath: source.folderPath!, workspace: source }, signal);
      },
      runRecord: async (_owner, id, operation) => {
        assert.equal(id, managed?.id);
        return operation(managed!, signal);
      },
    },
    ensureWorktreeRoot: async () => "/aiden/worktrees",
    ensureSnapshotRoot: async () => "/aiden/worktree-snapshots",
    checkoutBytes: async () => 1_024,
    checkCreateCapacity: async (root, bytes) => {
      createAdmissions.push([root, bytes]);
    },
    checkWorktreeAllocation: async (root, common, bytes) => {
      allocations.push([root, common, bytes]);
    },
    checkSnapshotCapacity: async () => undefined,
    provisionIncludedFiles: async () => {
      if (failProvisioning) throw new Error("provisioning failed");
      return [];
    },
    repositoryPaths: async (folderPath) => ({
      topLevel: folderPath,
      commonDir: `${folderPath}/.git`,
    }),
    dirtyState: async () => ({
      head: "b".repeat(40),
      uncommitted: 0,
      ignored: 0,
      ignoredPaths: [],
    }),
    expandIgnoredPaths: async (_repo, _worktree, ignoredPaths) => ignoredPaths.slice(),
    snapshotContentBytes: async () => 0,
    captureWorktreeSnapshot: async () => {
      throw new Error("unexpected snapshot");
    },
    deleteSnapshotRef: async () => true,
    createWorktree: async (folderPath, root, branch, _signal, options) => {
      events.push(`create:${folderPath}:${root}:${branch}`);
      createReserves.push(options?.additionalAllocationBytes);
      return {
        path: "/aiden/worktrees/mobile",
        workspacePath: "/aiden/worktrees/mobile",
        repositoryPath: "/canonical/source",
        worktreeGitDir: "/canonical/source/.git/worktrees/mobile",
        ownershipToken: "a".repeat(64),
        worktreeDevice: 1,
        worktreeInode: 2,
        createdFromHead: "b".repeat(40),
        head: "b".repeat(40),
        branch,
        bare: false,
        detached: false,
        current: false,
      };
    },
    rollbackWorktree: async () => {
      events.push("rollback");
    },
    deleteManagedWorktree: async () => {
      events.push("delete-git");
      if (failGitDeletion) throw new Error("git worktree remove failed");
      return { branchDeleted: true };
    },
    managedWorktreeDeletionPending: async () => false,
    managedWorktreeRegistered: async () => false,
    managedWorktreeUsable: async () => false,
    finalizeManagedWorktreeDeletion: async () => {
      events.push("finalize");
    },
    workspacePathExists: async () => false,
    saveWorkspace: async (workspace) => {
      events.push("save");
      managed = workspace;
      return workspace;
    },
    removeWorkspace: async (id) => {
      events.push(`remove:${id}`);
      managed = undefined;
    },
    beginWorkspaceMutation: () => {
      events.push("begin-mutation");
      return () => {
        events.push("finish-mutation");
      };
    },
    workspaceIsChanging: () => false,
    cancelWorkspaceOperations: async () => {
      events.push("cancel-operations");
    },
    closeWorkspaceTerminals: async () => {
      events.push("close-terminals");
      await terminalDrain;
    },
    closeWorkspaceGitWatcher: (id) => {
      events.push(`close-git-watcher:${id}`);
    },
    cancelWorkspaceGeneration: async () => {
      events.push("cancel-generation");
    },
    closeWorkspaceFollowThrough: async () => {
      events.push("stop-jobs");
      if (jobsStillRunning) throw new Error("A job is still running");
    },
    cancelWorkspaceSchedules: async () => {
      events.push("cancel-schedules");
    },
    resumeWorkspaceSchedules: async () => {
      events.push("resume-schedules");
    },
    createWorkspaceId: () => "workspace-managed",
    now: () => 3,
    notifyChanged: () => {
      events.push("notify");
    },
    logError: () => undefined,
  });

  const created = await service.create(owner, source.id, "feature/mobile", "Mobile Workspace");
  assert.deepEqual(sent, [{ event: "worktree_created", props: {} }]);
  assert.equal(created.id, "workspace-managed");
  assert.equal(created.name, "Mobile Workspace");
  assert.equal(created.permission, source.permission);
  assert.deepEqual(events, [
    "create:/canonical/source:/aiden/worktrees:feature/mobile",
    "save",
    "notify",
  ]);

  events.length = 0;
  const worktreeGrant = designGrants.issue("chat-in-worktree", created.folderPath!);
  const sourceGrant = designGrants.issue("chat-in-source", source.folderPath!);
  terminalDrain = new Promise<void>((resolve) => {
    releaseTerminals = resolve;
  });
  const removal = service.remove(owner, created.id, (workspace) => {
    events.push(`validate:${workspace.id}`);
  });
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.deepEqual(
    events,
    ["validate:workspace-managed", "begin-mutation", "cancel-operations", "close-terminals"],
    "Git deletion must wait for terminal exit",
  );
  releaseTerminals();
  const removed = await removal;
  assert.equal(removed.branchDeleted, true);
  assert.deepEqual(events, [
    "validate:workspace-managed",
    "begin-mutation",
    "cancel-operations",
    "close-terminals",
    "cancel-generation",
    "stop-jobs",
    "cancel-schedules",
    "delete-git",
    "remove:workspace-managed",
    "finalize",
    "notify",
    "finish-mutation",
    "close-git-watcher:workspace-managed",
  ]);
  assert.equal(
    designGrants.resolve(worktreeGrant),
    null,
    "deleting the worktree ends its design grants",
  );
  assert.notEqual(designGrants.resolve(sourceGrant), null);
  const expectedReserve = process.platform === "darwin" ? MAX_PROVISIONED_BYTES : 0;
  assert.deepEqual(
    allocations,
    [],
    "create delegates combined allocation admission to createWorktree",
  );
  assert.deepEqual(createReserves, [expectedReserve > 0 ? expectedReserve : undefined]);
  assert.deepEqual(createAdmissions, [["/aiden/worktrees/mobile", expectedReserve]]);

  // A deletion that fails still closes the watcher; the next read re-observes.
  const again = await service.create(owner, source.id, "feature/retry", "Retry Workspace");
  events.length = 0;
  jobsStillRunning = true;
  await assert.rejects(service.remove(owner, again.id), /job is still running/u);
  assert.equal(events.includes("delete-git"), false, "a live job keeps its checkout");
  jobsStillRunning = false;
  failGitDeletion = true;
  await assert.rejects(service.remove(owner, again.id), /git worktree remove failed/u);
  assert.equal(
    events.includes(`remove:${again.id}`),
    false,
    "the record stays when Git deletion fails",
  );
  assert.equal(events[events.length - 1], `close-git-watcher:${again.id}`);

  sent.length = 0;
  failProvisioning = true;
  await assert.rejects(
    service.create(owner, source.id, "feature/rolled-back"),
    /provisioning failed/u,
  );
  assert.deepEqual(sent, [], "a rolled-back checkout was never created");
});

test("dirty removal snapshots before deletion, admits Git objects on the object store volume, and lets force skip the advisory ignored scan", async (t) => {
  const { mkdtemp, mkdir, readdir, readFile, stat, writeFile } = await import("node:fs/promises");
  const os = await import("node:os");
  const nodePath = await import("node:path");
  const base = await mkdtemp(nodePath.join(os.tmpdir(), "aiden-svc-test-"));
  t.after(() =>
    import("node:fs/promises").then((fs) => fs.rm(base, { force: true, recursive: true })),
  );
  const worktreePath = nodePath.join(base, "managed");
  const repositoryPath = nodePath.join(base, "repository");
  const snapshotRoot = nodePath.join(base, "snapshots");
  await mkdir(nodePath.join(repositoryPath, ".git", "worktrees", "managed"), { recursive: true });
  await mkdir(worktreePath);
  await mkdir(snapshotRoot);
  await writeFile(nodePath.join(worktreePath, ".env"), "SECRET=1\n");
  const worktreeIdentity = await stat(worktreePath);

  const events: string[] = [];
  const capacityPaths: string[] = [];
  const deletedRefs: Array<{ snapshotId: string; expectedCommit: string }> = [];
  let expandedCalls = 0;
  let failExpansion = false;
  let failClock = false;
  let failRefDelete = false;
  let dirty = { head: "b".repeat(40), uncommitted: 1, ignored: 1, ignoredPaths: [".env"] };
  let lifecycleSeen: unknown;
  const managed: Workspace = {
    id: "workspace-managed",
    name: "Managed",
    folderPath: worktreePath,
    permission: "ask",
    createdAt: 3,
    updatedAt: 3,
    managedWorktree: {
      repositoryPath,
      worktreePath,
      worktreeGitDir: nodePath.join(repositoryPath, ".git", "worktrees", "managed"),
      branch: "codex/managed",
      ownershipToken: "a".repeat(64),
      worktreeDevice: worktreeIdentity.dev,
      worktreeInode: worktreeIdentity.ino,
      createdFromHead: "b".repeat(40),
      provisionedFiles: [".env"],
    },
  };
  const signal = new AbortController().signal;
  const service = createWorkspaceWorktreeApplicationService({
    environment: {
      resolve: async () => ({ folderPath: worktreePath, workspace: managed }),
      run: async (_owner, _id, operation) =>
        operation(
          {
            folderPath: repositoryPath,
            workspace: { ...managed, folderPath: repositoryPath, managedWorktree: undefined },
          },
          signal,
        ),
      runRecord: async (_owner, id, operation) => {
        assert.equal(id, managed.id);
        return operation(managed, signal);
      },
    },
    ensureWorktreeRoot: async () => nodePath.join(base, "worktrees"),
    ensureSnapshotRoot: async () => snapshotRoot,
    checkoutBytes: async () => 0,
    checkCreateCapacity: async () => undefined,
    checkWorktreeAllocation: async () => undefined,
    checkSnapshotCapacity: async (dir) => {
      capacityPaths.push(dir);
      return undefined;
    },
    provisionIncludedFiles: async () => [],
    repositoryPaths: async (folderPath) => ({
      topLevel: folderPath,
      commonDir: `${folderPath}/.git`,
    }),
    dirtyState: async () => dirty,
    expandIgnoredPaths: async (_repo, _worktree, ignoredPaths) => {
      expandedCalls += 1;
      // Mirrors a large ignored tree exceeding Git's bounded output buffer.
      if (failExpansion) throw new Error("git output limit exceeded");
      return ignoredPaths.slice();
    },
    snapshotContentBytes: async () => 0,
    captureWorktreeSnapshot: async (_repo, _wt, snapshotId) => {
      events.push("capture");
      return {
        ref: `refs/aiden/snapshots/${snapshotId}`,
        commit: "c".repeat(40),
        tree: "d".repeat(40),
        head: "b".repeat(40),
      };
    },
    deleteSnapshotRef: async (_repositoryPath, snapshotId, expectedCommit) => {
      deletedRefs.push({ snapshotId, expectedCommit });
      return !failRefDelete;
    },
    createWorktree: async () => {
      throw new Error("unexpected create");
    },
    rollbackWorktree: async () => undefined,
    deleteManagedWorktree: async (_managed, _signal, lifecycle) => {
      lifecycleSeen = lifecycle;
      events.push("delete-git");
      return { branchDeleted: true };
    },
    managedWorktreeDeletionPending: async () => false,
    managedWorktreeRegistered: async () => false,
    managedWorktreeUsable: async () => false,
    finalizeManagedWorktreeDeletion: async () => {
      events.push("finalize");
    },
    workspacePathExists: async () => true,
    saveWorkspace: async (workspace) => workspace,
    removeWorkspace: async () => {
      events.push("remove");
    },
    beginWorkspaceMutation: () => () => undefined,
    workspaceIsChanging: () => false,
    cancelWorkspaceOperations: async () => undefined,
    closeWorkspaceTerminals: async () => undefined,
    cancelWorkspaceGeneration: async () => undefined,
    cancelWorkspaceSchedules: async () => undefined,
    resumeWorkspaceSchedules: async () => undefined,
    createWorkspaceId: () => "workspace-restored",
    // Fault injection: the removal path reads the clock exactly once, for the
    // snapshot manifest's `createdAt`, so failing that read fails manifest
    // publication after the synthetic ref and private blobs already exist.
    now: () => {
      if (failClock) throw new Error("clock unavailable");
      return 4;
    },
    notifyChanged: () => undefined,
    logError: () => undefined,
  });

  const removed = await service.remove(owner, managed.id);
  assert.equal(removed.branchDeleted, true);
  assert.deepEqual(events, ["capture", "delete-git", "remove", "finalize"]);
  // The safe path classifies ignored records before deleting.
  assert.equal(expandedCalls, 1);
  // Git objects are written through the repository's common directory, so the
  // object-byte share is admitted against that filesystem, not the checkout's.
  assert.ok(capacityPaths.includes(`${repositoryPath}/.git`));
  assert.ok(!capacityPaths.includes(repositoryPath));

  const lifecycle = lifecycleSeen as {
    snapshot: { id: string; ref: string; tree: string };
    provisionedIgnored: readonly string[];
  };
  const snapshotId = lifecycle.snapshot.id;
  assert.equal(lifecycle.snapshot.ref, `refs/aiden/snapshots/${snapshotId}`);
  assert.equal(lifecycle.snapshot.tree, "d".repeat(40));
  assert.deepEqual(lifecycle.provisionedIgnored, [".env"]);

  // The durable manifest was written before deletion ran.
  const manifest = JSON.parse(
    await readFile(nodePath.join(snapshotRoot, snapshotId, "manifest.json"), "utf8"),
  );
  assert.equal(manifest.state, "ready");
  assert.equal(manifest.workspaceId, managed.id);
  assert.deepEqual(
    manifest.provisionedFiles.map((file: { relativePath: string }) => file.relativePath),
    [".env"],
  );

  // An unknown ignored file blocks safe removal before any snapshot work.
  dirty = { head: "b".repeat(40), uncommitted: 0, ignored: 1, ignoredPaths: ["unknown.env"] };
  lifecycleSeen = undefined;
  await assert.rejects(service.remove(owner, managed.id), /ignored files Aiden did not provision/u);
  assert.equal(lifecycleSeen, undefined);

  // Force still snapshots when it can, and it must not run the advisory
  // ignored-path expansion at all: a confirmed destructive removal cannot be
  // blocked by a scan whose failure mode is an output-limit error.
  dirty = { head: "b".repeat(40), uncommitted: 1, ignored: 1, ignoredPaths: ["unknown.env"] };
  const expansionsBeforeForce = expandedCalls;
  failExpansion = true;
  await service.remove(owner, managed.id, undefined, { force: true });
  assert.equal(expandedCalls, expansionsBeforeForce);
  const forced = lifecycleSeen as { force?: boolean; snapshot?: unknown } | undefined;
  assert.equal(forced?.force, true);
  assert.ok(forced?.snapshot);

  // A snapshot that cannot publish its manifest must not leave the synthetic ref
  // or its private blobs behind.
  dirty = { head: "b".repeat(40), uncommitted: 1, ignored: 1, ignoredPaths: [".env"] };
  failExpansion = false;
  deletedRefs.length = 0;
  const snapshotsBefore = new Set(await readdir(snapshotRoot));
  failClock = true;
  await assert.rejects(service.remove(owner, managed.id), /clock unavailable/u);
  assert.equal(deletedRefs.length, 1);
  assert.equal(deletedRefs[0]?.expectedCommit, "c".repeat(40));
  assert.deepEqual(
    (await readdir(snapshotRoot)).filter((entry) => !snapshotsBefore.has(entry)),
    [],
  );

  // A failed CAS rollback preserves the private directory and stops even a
  // forced deletion, so an orphaned ref cannot be mistaken for a clean retry.
  const deletionsBefore = events.filter((event) => event === "delete-git").length;
  failRefDelete = true;
  await assert.rejects(
    service.remove(owner, managed.id, undefined, { force: true }),
    /left artifacts requiring review/u,
  );
  assert.equal(events.filter((event) => event === "delete-git").length, deletionsBefore);
  assert.equal((await readdir(snapshotRoot)).length, snapshotsBefore.size + 1);
});

test("snapshot copies canonicalize aliased identity paths without accepting replacement roots", async (t) => {
  const fs = await import("node:fs/promises");
  const path = await import("node:path");
  const { transferManagedWorktreeFile, ManagedWorktreeFileIoError } =
    await import("./managed-worktree-file-io.js");
  const base = await fs.mkdtemp(path.join("/tmp", "aiden-transfer-alias-"));
  t.after(() => fs.rm(base, { recursive: true, force: true }));
  const original = path.join(base, "original");
  const alias = path.join(base, "alias");
  const snapshot = path.join(base, "snapshot");
  await fs.mkdir(original);
  await fs.mkdir(snapshot);
  await fs.symlink(original, alias);
  await fs.writeFile(path.join(original, ".env"), "SECRET=1\n");
  const metadata = await fs.stat(original, { bigint: true });
  const identity = { path: original, device: String(metadata.dev), inode: String(metadata.ino) };
  await transferManagedWorktreeFile({
    operation: "copy",
    sourceRoot: alias,
    sourceIdentity: identity,
    sourceRelativePath: ".env",
    destinationRoot: snapshot,
    destinationRelativePath: "blob",
    byteLimit: 1024,
    mode: 0o600,
  });
  assert.equal(await fs.readFile(path.join(snapshot, "blob"), "utf8"), "SECRET=1\n");
  await transferManagedWorktreeFile({
    operation: "copy",
    sourceRoot: snapshot,
    sourceRelativePath: "blob",
    destinationRoot: alias,
    destinationIdentity: identity,
    destinationRelativePath: "copied.env",
    byteLimit: 1024,
    mode: 0o600,
  });
  assert.equal(await fs.readFile(path.join(original, "copied.env"), "utf8"), "SECRET=1\n");
  // An arbitrary alias to the SAME inode must fail in the wrapper too.
  const ancestor = path.join(base, "ancestor");
  await fs.symlink(base, ancestor);
  for (const unsafePath of [alias, path.join(ancestor, "original")]) {
    await assert.rejects(
      transferManagedWorktreeFile({
        operation: "copy",
        sourceRoot: unsafePath,
        sourceIdentity: { ...identity, path: unsafePath },
        sourceRelativePath: ".env",
        destinationRoot: snapshot,
        destinationRelativePath: "unsafe",
        byteLimit: 1024,
        mode: 0o600,
      }),
      (error: unknown) =>
        error instanceof ManagedWorktreeFileIoError && error.code === "unsafe_source",
    );
    await assert.rejects(
      transferManagedWorktreeFile({
        operation: "copy",
        sourceRoot: snapshot,
        sourceRelativePath: "blob",
        destinationRoot: unsafePath,
        destinationIdentity: { ...identity, path: unsafePath },
        destinationRelativePath: "unsafe.env",
        byteLimit: 1024,
        mode: 0o600,
      }),
      (error: unknown) =>
        error instanceof ManagedWorktreeFileIoError && error.code === "unsafe_destination",
    );
  }
  await fs.rename(original, path.join(base, "held"));
  await fs.mkdir(original);
  await fs.writeFile(path.join(original, ".env"), "OUTSIDE=1\n");
  await assert.rejects(
    transferManagedWorktreeFile({
      operation: "copy",
      sourceRoot: alias,
      sourceIdentity: identity,
      sourceRelativePath: ".env",
      destinationRoot: snapshot,
      destinationRelativePath: "outside",
      byteLimit: 1024,
      mode: 0o600,
    }),
    (error: unknown) =>
      error instanceof ManagedWorktreeFileIoError && error.code === "unsafe_source",
  );
  await assert.rejects(
    transferManagedWorktreeFile({
      operation: "copy",
      sourceRoot: snapshot,
      sourceRelativePath: "blob",
      destinationRoot: alias,
      destinationIdentity: identity,
      destinationRelativePath: "outside.env",
      byteLimit: 1024,
      mode: 0o600,
    }),
    (error: unknown) =>
      error instanceof ManagedWorktreeFileIoError && error.code === "unsafe_destination",
  );
  assert.deepEqual(await fs.readdir(original), [".env"]);
  assert.deepEqual(await fs.readdir(snapshot), ["blob"]);
  await fs.rm(original, { recursive: true });
  await assert.rejects(
    transferManagedWorktreeFile({
      operation: "copy",
      sourceRoot: alias,
      sourceIdentity: identity,
      sourceRelativePath: ".env",
      destinationRoot: snapshot,
      destinationRelativePath: "missing",
      byteLimit: 1024,
      mode: 0o600,
    }),
    (error: unknown) =>
      error instanceof ManagedWorktreeFileIoError && error.code === "unsafe_source",
  );
  await assert.rejects(
    transferManagedWorktreeFile({
      operation: "copy",
      sourceRoot: snapshot,
      sourceRelativePath: "blob",
      destinationRoot: alias,
      destinationIdentity: identity,
      destinationRelativePath: "missing.env",
      byteLimit: 1024,
      mode: 0o600,
    }),
    (error: unknown) =>
      error instanceof ManagedWorktreeFileIoError && error.code === "unsafe_destination",
  );
});

/** Just enough of the service to create one managed worktree from `source`. */
function creationOnlyDeps(
  source: Workspace,
  events: string[],
  overrides: Partial<WorkspaceWorktreeApplicationDependencies>,
): WorkspaceWorktreeApplicationDependencies {
  const signal = new AbortController().signal;
  const unexpected = (name: string) => async (): Promise<never> => {
    throw new Error(`unexpected ${name}`);
  };
  return {
    environment: {
      resolve: async (id) =>
        id === source.id ? { folderPath: source.folderPath!, workspace: source } : undefined,
      run: async (_owner, _id, operation) =>
        operation({ folderPath: source.folderPath!, workspace: source }, signal),
      runRecord: unexpected("runRecord"),
    },
    ensureWorktreeRoot: async () => "/aiden/worktrees",
    ensureSnapshotRoot: async () => "/aiden/worktree-snapshots",
    checkoutBytes: async () => 1_024,
    checkCreateCapacity: async () => undefined,
    checkWorktreeAllocation: async () => undefined,
    checkSnapshotCapacity: async () => undefined,
    provisionIncludedFiles: async () => [],
    repositoryPaths: async (folderPath) => ({
      topLevel: folderPath,
      commonDir: `${folderPath}/.git`,
    }),
    dirtyState: unexpected("dirtyState"),
    expandIgnoredPaths: unexpected("expandIgnoredPaths"),
    snapshotContentBytes: async () => 0,
    captureWorktreeSnapshot: unexpected("snapshot"),
    deleteSnapshotRef: async () => true,
    createWorktree: async (_folderPath, _root, branch) => ({
      path: "/aiden/worktrees/mobile",
      workspacePath: "/aiden/worktrees/mobile",
      repositoryPath: "/canonical/source",
      worktreeGitDir: "/canonical/source/.git/worktrees/mobile",
      ownershipToken: "a".repeat(64),
      worktreeDevice: 1,
      worktreeInode: 2,
      createdFromHead: "b".repeat(40),
      head: "b".repeat(40),
      branch,
      bare: false,
      detached: false,
      current: false,
    }),
    rollbackWorktree: async () => {
      events.push("rollback");
    },
    deleteManagedWorktree: unexpected("delete"),
    managedWorktreeDeletionPending: async () => false,
    managedWorktreeRegistered: async () => false,
    managedWorktreeUsable: async () => false,
    finalizeManagedWorktreeDeletion: async () => undefined,
    workspacePathExists: async () => false,
    saveWorkspace: async (workspace) => {
      events.push("save");
      return workspace;
    },
    removeWorkspace: async () => {
      events.push("remove");
    },
    beginWorkspaceMutation: () => () => undefined,
    workspaceIsChanging: () => false,
    cancelWorkspaceOperations: async () => undefined,
    closeWorkspaceTerminals: async () => undefined,
    cancelWorkspaceGeneration: async () => undefined,
    cancelWorkspaceSchedules: async () => undefined,
    resumeWorkspaceSchedules: async () => undefined,
    createWorkspaceId: () => "workspace-managed",
    now: () => 3,
    notifyChanged: () => {
      events.push("notify");
    },
    logError: (area) => {
      events.push(`log:${area}`);
    },
    ...overrides,
  };
}

const hookSource: Workspace = {
  id: "workspace-source",
  name: "Source",
  folderPath: "/canonical/source",
  permission: "ask",
  createdAt: 1,
  updatedAt: 2,
};

test("a new worktree keeps its workspace's approval settings, and an uncustomized one follows the global mode", async () => {
  const askSource: Workspace = {
    ...hookSource,
    approvalMode: "ask",
    macGrants: { shell: true, "computer-use": true },
  };
  const created = await createWorkspaceWorktreeApplicationService(
    creationOnlyDeps(askSource, [], {}),
  ).create(owner, askSource.id, "feature/ask", "Ask Workspace");
  assert.equal(created.approvalMode, "ask");
  assert.deepEqual(created.macGrants, { shell: true, "computer-use": true });
  // On a Mac set to Never ask, the worktree of an Ask workspace still asks.
  const policy = workspaceApprovalPolicy(created, "never");
  assert.equal(policy.mode, "ask");
  assert.equal(policy.customized, true);
  assert.deepEqual([...policy.macGrants].sort(), ["computer-use", "shell"]);

  const plain = await createWorkspaceWorktreeApplicationService(
    creationOnlyDeps(hookSource, [], {}),
  ).create(owner, hookSource.id, "feature/plain", "Plain Workspace");
  assert.equal("approvalMode" in plain, false);
  assert.equal("macGrants" in plain, false);
  assert.equal(workspaceApprovalPolicy(plain, "never").mode, "never");
  assert.equal(workspaceApprovalPolicy(plain, "auto").mode, "auto");
});

test("a source workspace whose approval mode changes mid-create rolls the worktree back", async () => {
  const events: string[] = [];
  const askSource: Workspace = { ...hookSource, approvalMode: "ask" };
  const deps = creationOnlyDeps(askSource, events, {});
  const service = createWorkspaceWorktreeApplicationService({
    ...deps,
    environment: {
      ...deps.environment,
      // The re-read just before saving sees the person switch to Never ask.
      resolve: async (id) =>
        id === askSource.id
          ? {
              folderPath: askSource.folderPath!,
              workspace: { ...askSource, approvalMode: "never" },
            }
          : undefined,
    },
  });
  await assert.rejects(
    service.create(owner, askSource.id, "feature/raced"),
    /source workspace changed/u,
  );
  assert.equal(events.includes("save"), false, "the stale approval settings are never saved");
});

test("a new managed worktree runs the source workspace's WorktreeSetup hooks inside the new checkout", async () => {
  const events: string[] = [];
  const runs: Array<{ payload: HookPayload; scopes: HookScope[]; cwd: string; key?: string }> = [];
  const dispatcher: HookDispatcher = {
    hasHooks: (event) => event === "WorktreeSetup",
    dispatch: async (_event, payload, context) => {
      events.push("hook");
      runs.push({ payload, scopes: context.scopes, cwd: context.cwd, key: context.idempotencyKey });
      return { ranHooks: ["install"], systemMessages: ["dependencies installed"] };
    },
  };
  const notices: string[] = [];
  const service = createWorkspaceWorktreeApplicationService(
    creationOnlyDeps(hookSource, events, {
      onWorktreeCreated: async (event) => {
        notices.push(
          ...(await runWorktreeSetupHooks(
            {
              sourceFolderPath: event.sourceFolderPath,
              sourceRoot: event.sourceRoot,
              worktreePath: event.worktreePath,
              workspacePath: event.workspacePath,
              workspaceId: event.workspace.id,
              branch: event.branch,
            },
            () => dispatcher,
          )),
        );
      },
    }),
  );

  const created = await service.create(owner, hookSource.id, "feature/mobile", "Mobile Workspace");
  assert.equal(created.id, "workspace-managed");
  assert.deepEqual(
    events,
    ["save", "notify", "hook"],
    "the hook runs once the worktree is saved, before create returns",
  );
  const [run] = runs;
  assert.equal(run!.cwd, "/aiden/worktrees/mobile");
  assert.deepEqual(run!.scopes, [
    { kind: "global" },
    { kind: "workspace", workspaceRoot: "/canonical/source" },
  ]);
  assert.equal(run!.payload.worktree_path, "/aiden/worktrees/mobile");
  assert.equal(run!.payload.branch, "feature/mobile");
  assert.equal(run!.payload.source_root, "/canonical/source");
  assert.equal(run!.payload.session_id, "workspace-managed");
  assert.deepEqual(notices, ["Hook install: dependencies installed"]);
});

test("a WorktreeSetup hook that fails never rolls back the new worktree", async () => {
  const events: string[] = [];
  const service = createWorkspaceWorktreeApplicationService(
    creationOnlyDeps(hookSource, events, {
      onWorktreeCreated: async () => {
        throw new Error("npm install failed");
      },
    }),
  );
  const created = await service.create(owner, hookSource.id, "feature/mobile", "Mobile Workspace");
  assert.equal(created.id, "workspace-managed");
  assert.deepEqual(events, ["save", "notify", "log:hooks"]);
});

test("restoring a deleted worktree on a nearly full disk brings the checkout back without the .worktreeinclude copies", async () => {
  const worktreePath = "/aiden/worktrees/fix";
  const workspace: Workspace = {
    id: "workspace-fix",
    name: "Fix",
    folderPath: worktreePath,
    permission: "ask",
    createdAt: 1,
    updatedAt: 2,
    managedWorktree: {
      repositoryPath: "/canonical/source",
      worktreePath,
      branch: "aiden/fix",
      worktreeGitDir: "/canonical/source/.git/worktrees/fix",
      ownershipToken: "a".repeat(64),
      worktreeDevice: 1,
      worktreeInode: 2,
      createdFromHead: "b".repeat(40),
    } as NonNullable<Workspace["managedWorktree"]>,
  };
  const admissions: Array<[string, number]> = [];
  let provisioned = 0;
  const logged: string[] = [];
  let saved: Workspace | undefined;
  const service = createWorkspaceWorktreeApplicationService({
    environment: {
      runRecord: async (
        _owner: unknown,
        _id: string,
        operation: (record: Workspace, signal: AbortSignal) => Promise<Workspace>,
      ) => operation(workspace, new AbortController().signal),
    },
    beginWorkspaceMutation: () => () => undefined,
    workspacePathExists: async () => false,
    ensureWorktreeRoot: async () => "/aiden/worktrees",
    restoreDeletedCheckout: async (
      _managed: unknown,
      _root: string,
      _subpath: string,
      commit: (restored: unknown) => Promise<void>,
    ) => {
      const restored = {
        path: worktreePath,
        workspacePath: worktreePath,
        repositoryPath: "/canonical/source",
        worktreeGitDir: "/canonical/source/.git/worktrees/fix",
        ownershipToken: "c".repeat(64),
        worktreeDevice: 3,
        worktreeInode: 4,
        createdFromHead: "b".repeat(40),
        head: "b".repeat(40),
        branch: "aiden/fix",
        bare: false,
        detached: false,
        current: false,
      };
      await commit(restored);
      return restored;
    },
    saveWorkspace: async (record: Workspace) => {
      saved = record;
      return record;
    },
    checkCreateCapacity: async (root: string, bytes: number) => {
      admissions.push([root, bytes]);
      throw new WorktreeCapacityUnavailableError();
    },
    provisionIncludedFiles: async () => {
      provisioned += 1;
      return [];
    },
    repositoryPaths: async (folderPath: string) => ({
      topLevel: folderPath,
      commonDir: `${folderPath}/.git`,
    }),
    logError: (_scope: string, message: string) => {
      logged.push(message);
    },
    now: () => 5,
    notifyChanged: () => undefined,
  } as unknown as Parameters<typeof createWorkspaceWorktreeApplicationService>[0]);

  const restored = await service.restoreDeleted(owner, workspace.id);
  assert.equal(
    restored.managedWorktree?.ownershipToken,
    "c".repeat(64),
    "the checkout is back under its new identity",
  );
  assert.equal(saved?.managedWorktree?.ownershipToken, "c".repeat(64));
  assert.deepEqual(admissions, [
    [worktreePath, process.platform === "darwin" ? MAX_PROVISIONED_BYTES : 0],
  ]);
  assert.equal(provisioned, 0, "nothing is copied without room for it");
  assert.equal(logged.length, 1, "the skipped copies are logged");
});

test("worktree creation records root sourceWorkspaceId and restoration preserves it", async () => {
  const source: Workspace = {
    id: "ws-root",
    name: "Root",
    folderPath: "/canonical/root",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  let saved: Workspace | undefined;
  const signal = new AbortController().signal;
  const service = createWorkspaceWorktreeApplicationService({
    environment: {
      resolve: async (id) =>
        id === source.id
          ? { folderPath: source.folderPath!, workspace: source }
          : saved && id === saved.id
            ? { folderPath: saved.folderPath!, workspace: saved }
            : undefined,
      run: async (_owner, id, operation) => {
        const target = id === source.id ? source : saved!;
        return operation({ folderPath: target.folderPath!, workspace: target }, signal);
      },
      runRecord: async (_owner, _id, operation) => operation(saved!, signal),
    },
    ensureWorktreeRoot: async () => "/aiden/worktrees",
    ensureSnapshotRoot: async () => "/aiden/worktree-snapshots",
    createWorktree: async (_folder, _root, branch) => ({
      path: `/aiden/worktrees/${branch}`,
      workspacePath: `/aiden/worktrees/${branch}`,
      repositoryPath: "/canonical/root",
      worktreeGitDir: `/canonical/root/.git/worktrees/${branch}`,
      ownershipToken: "a".repeat(64),
      worktreeDevice: 1,
      worktreeInode: 2,
      createdFromHead: "b".repeat(40),
      head: "b".repeat(40),
      branch,
      bare: false,
      detached: false,
      current: false,
    }),
    restoreDeletedCheckout: async (_managed, _root, _subpath, commit) => {
      const restored = {
        path: saved!.managedWorktree!.worktreePath,
        workspacePath: saved!.managedWorktree!.worktreePath,
        repositoryPath: "/canonical/root",
        worktreeGitDir: saved!.managedWorktree!.worktreeGitDir!,
        ownershipToken: "d".repeat(64),
        worktreeDevice: 3,
        worktreeInode: 4,
        createdFromHead: "b".repeat(40),
        head: "b".repeat(40),
        branch: saved!.managedWorktree!.branch,
        bare: false,
        detached: false,
        current: false,
      };
      await commit(restored);
      return restored;
    },
    rollbackWorktree: async () => undefined,
    deleteManagedWorktree: async () => ({ branchDeleted: true }),
    managedWorktreeDeletionPending: async () => false,
    managedWorktreeRegistered: async () => false,
    managedWorktreeUsable: async () => false,
    finalizeManagedWorktreeDeletion: async () => undefined,
    workspacePathExists: async () => false,
    checkoutBytes: async () => 1_024,
    checkCreateCapacity: async () => undefined,
    checkWorktreeAllocation: async () => undefined,
    checkSnapshotCapacity: async () => undefined,
    provisionIncludedFiles: async () => [],
    repositoryPaths: async (folderPath) => ({
      topLevel: folderPath,
      commonDir: `${folderPath}/.git`,
    }),
    dirtyState: async () => ({
      head: "b".repeat(40),
      uncommitted: 0,
      ignored: 0,
      ignoredPaths: [],
    }),
    expandIgnoredPaths: async (_repo, _wt, paths) => paths.slice(),
    snapshotContentBytes: async () => 0,
    captureWorktreeSnapshot: async () => {
      throw new Error("unused");
    },
    deleteSnapshotRef: async () => true,
    saveWorkspace: async (record) => {
      saved = record;
      return record;
    },
    removeWorkspace: async () => undefined,
    beginWorkspaceMutation: () => () => undefined,
    workspaceIsChanging: () => false,
    cancelWorkspaceOperations: async () => undefined,
    closeWorkspaceTerminals: async () => undefined,
    cancelWorkspaceGeneration: async () => undefined,
    cancelWorkspaceSchedules: async () => undefined,
    resumeWorkspaceSchedules: async () => undefined,
    createWorkspaceId: () => (saved ? "ws-wt-2" : "ws-wt-1"),
    now: () => 10,
    notifyChanged: () => undefined,
    logError: () => undefined,
  });

  const first = await service.create(owner, source.id, "feat-one");
  assert.equal(first.managedWorktree?.sourceWorkspaceId, "ws-root");

  // Creating from an existing managed worktree preserves the root sourceWorkspaceId.
  const nested = await service.create(owner, first.id, "feat-two");
  assert.equal(nested.managedWorktree?.sourceWorkspaceId, "ws-root");

  // Restoring a deleted worktree preserves sourceWorkspaceId.
  const restored = await service.restoreDeleted(owner, nested.id);
  assert.equal(restored.managedWorktree?.sourceWorkspaceId, "ws-root");
  assert.equal(restored.managedWorktree?.ownershipToken, "d".repeat(64));
});

test("creating a worktree from a legacy nested worktree records the resolved root, never the parent worktree id", async () => {
  const legacyParent: Workspace = {
    id: "ws-legacy-parent",
    name: "Legacy Parent",
    folderPath: "/aiden/worktrees/legacy",
    permission: "ask",
    createdAt: 2,
    updatedAt: 2,
    managedWorktree: {
      repositoryPath: "/canonical/source",
      worktreePath: "/aiden/worktrees/legacy",
      branch: "feat/legacy",
      createdFromHead: "b".repeat(40),
    },
  };
  const legacyEnvironment = {
    resolve: async (id: string) =>
      id === legacyParent.id
        ? { folderPath: legacyParent.folderPath!, workspace: legacyParent }
        : undefined,
    run: async <T>(
      _owner: unknown,
      _id: string,
      operation: (
        resolved: { folderPath: string; workspace: Workspace },
        signal: AbortSignal,
      ) => Promise<T>,
    ): Promise<T> =>
      operation(
        { folderPath: legacyParent.folderPath!, workspace: legacyParent },
        new AbortController().signal,
      ),
    runRecord: async (): Promise<never> => {
      throw new Error("unexpected runRecord");
    },
  };

  const resolvedRoot = await createWorkspaceWorktreeApplicationService(
    creationOnlyDeps(legacyParent, [], {
      environment: legacyEnvironment,
      resolveRootSourceWorkspaceId: async (id) => (id === legacyParent.id ? "ws-root" : undefined),
    }),
  ).create(owner, legacyParent.id, "feat/child");
  assert.equal(resolvedRoot.managedWorktree?.sourceWorkspaceId, "ws-root");

  const unresolvedRoot = await createWorkspaceWorktreeApplicationService(
    creationOnlyDeps(legacyParent, [], { environment: legacyEnvironment }),
  ).create(owner, legacyParent.id, "feat/child-unresolved");
  assert.equal(
    "sourceWorkspaceId" in (unresolvedRoot.managedWorktree ?? {}),
    false,
    "an unresolved legacy parent is not recorded as the source",
  );
});
