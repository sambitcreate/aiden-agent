import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import * as fs from "node:fs/promises";
import fsPromises from "node:fs/promises";
import { createServer } from "node:http";
import { syncBuiltinESMExports } from "node:module";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import {
  languageFor,
  mapSnapshotWriteError,
  MAX_DISPLAY_PATH_LENGTH,
  MAX_WIRE_FILE_SIZE,
  parseWrite,
  projectedDocument,
  projectedFileEntry,
  projectedFileIndex,
  safeDisplayPath,
} from "./aiden-remote-file-helpers.js";
import { listWorkspaceFiles, WorkspaceFileError } from "./workspace-files.js";
import { AidenRemoteFileService } from "./aiden-remote-files.js";
import {
  AidenOpaqueHandleStore,
  inspectAidenFilesystemIdentity,
} from "./aiden-remote-opaque-handles.js";
import { AIDEN_REMOTE_BASE_PATH, type AidenRemoteCapability } from "./aiden-remote-protocol.js";
import { createAidenRemoteRequestHandler } from "./aiden-remote-router.js";
import { projectAidenRemoteWorkspace } from "./aiden-remote-workspaces.js";
import { AidenRemoteWorkspaceOwnerRegistry } from "./aiden-remote-workspace-owners.js";
import type { Workspace } from "./types.js";
import { createWorkspaceEnvironmentApplicationService } from "./workspace-environment-application-service.js";
import { WorkspaceMutationGate } from "./workspace-mutation-gate.js";
import { WorkspaceOperationRegistry } from "./workspace-operation-registry.js";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";

test("remote Files uses device/workspace-bound opaque handles and version-safe writes", async () => {
  const temporary = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-remote-files-"));
  const root = path.join(temporary, "workspace");
  const outside = path.join(temporary, "outside.txt");
  await fs.mkdir(path.join(root, "Sources"), { recursive: true });
  await fs.writeFile(path.join(root, "Sources", "App.swift"), "let value = 1\n", "utf8");
  await fs.writeFile(outside, "private\n", "utf8");
  const workspace: Workspace = {
    id: "workspace-1",
    name: "Project",
    folderPath: root,
    permission: "ask",
    createdAt: 1,
    updatedAt: 2,
  };
  const workspaces = new Map([[workspace.id, workspace]]);
  const application = createWorkspaceEnvironmentApplicationService({
    configStore: { getWorkspace: async (id) => workspaces.get(id) },
    workspaceMutationGate: new WorkspaceMutationGate(),
    workspaceOperationRegistry: new WorkspaceOperationRegistry(),
    assertManagedWorktreeAdmission: async () => undefined,
    realpath: fs.realpath,
    stat: fs.stat,
  });
  const handles = new AidenOpaqueHandleStore();
  const owners = new AidenRemoteWorkspaceOwnerRegistry();
  const service = new AidenRemoteFileService({
    instanceId: "instance-1",
    application,
    owners,
    handles,
  });

  try {
    if (process.platform === "darwin") {
      // Lazy pages do not read descendants, and directory handles remain device-bound.
      const alias = path.join(temporary, "alias");
      await fs.symlink(temporary, alias);
      workspace.folderPath = path.join(alias, "workspace");
      await assert.rejects(
        () => service.children("device-1", workspace.id),
        (error: unknown) =>
          error instanceof AidenRemoteServiceError && error.code === "filesystem_identity_changed",
      );
      workspace.folderPath = root;
      await fs.rm(alias);
      const originalRoot = path.join(temporary, "original-root");
      await fs.rename(root, originalRoot);
      await fs.symlink(temporary, root);
      await assert.rejects(
        () => service.children("device-1", workspace.id),
        (error: unknown) =>
          error instanceof AidenRemoteServiceError && error.code === "filesystem_identity_changed",
      );
      await fs.rm(root);
      await fs.rename(originalRoot, root);
      const rootPage = await service.children("device-1", workspace.id);
      assert.deepEqual(
        rootPage.entries.map((entry) => entry.displayPath),
        ["Sources"],
      );
      assert.equal(rootPage.directoryPath, "");
      // A replacement root lists afresh, but handles issued under the old root stay refused.
      await fs.rename(root, originalRoot);
      await fs.mkdir(path.join(root, "Sources"), { recursive: true });
      await fs.writeFile(path.join(root, "replacement.txt"), "outside replacement");
      assert.deepEqual(
        (await service.children("device-1", workspace.id)).entries.map(
          (entry) => entry.displayPath,
        ),
        ["Sources", "replacement.txt"],
      );
      await assert.rejects(
        () => service.children("device-1", workspace.id, rootPage.entries[0]!.id),
        (error: unknown) =>
          error instanceof AidenRemoteServiceError && error.code === "filesystem_identity_changed",
      );
      await fs.rm(root, { recursive: true });
      await fs.rename(originalRoot, root);
      const sources = rootPage.entries[0]!;
      const children = await service.children("device-1", workspace.id, sources.id);
      assert.deepEqual(
        children.entries.map((entry) => entry.displayPath),
        ["Sources/App.swift"],
      );
      const lazyDocument = await service.read("device-1", workspace.id, children.entries[0]!.id);
      assert.equal(lazyDocument.content, "let value = 1\n");
      const outsideLink = path.join(temporary, "outside-hardlink");
      await fs.link(path.join(root, "Sources", "App.swift"), outsideLink);
      assert.equal(
        (await service.children("device-1", workspace.id, sources.id)).entries.length,
        0,
      );
      await assert.rejects(() => service.read("device-1", workspace.id, lazyDocument.id));
      await assert.rejects(() =>
        service.write("device-1", workspace.id, lazyDocument.id, {
          content: "must not save",
          expectedVersion: lazyDocument.version,
        }),
      );
      assert.equal(await fs.readFile(outsideLink, "utf8"), "let value = 1\n");
      await fs.unlink(outsideLink);
      const savedLazyDocument = await service.write("device-1", workspace.id, lazyDocument.id, {
        content: "let value = 2\n",
        expectedVersion: lazyDocument.version,
      });
      assert.notEqual(savedLazyDocument.id, lazyDocument.id);
      assert.match(savedLazyDocument.warning ?? "", /previous version/);
      assert.equal(
        (await service.read("device-1", workspace.id, savedLazyDocument.id)).content,
        "let value = 2\n",
      );
      await assert.rejects(() => service.read("device-1", workspace.id, lazyDocument.id));
      await service.write("device-1", workspace.id, savedLazyDocument.id, {
        content: "let value = 1\n",
        expectedVersion: savedLazyDocument.version,
      });
      for (const name of await fs.readdir(path.join(root, "Sources"))) {
        if (name.includes("aiden-recovery")) await fs.rm(path.join(root, "Sources", name));
      }
      await assert.rejects(() => service.children("device-2", workspace.id, sources.id));
      await assert.rejects(() =>
        service.children("device-1", workspace.id, children.entries[0]!.id),
      );
      await fs.mkdir(path.join(root, "Many"));
      for (let number = 0; number < 205; number++)
        await fs.writeFile(path.join(root, "Many", `file${number}.txt`), "ok");
      const many = (await service.children("device-1", workspace.id)).entries.find(
        (entry) => entry.name === "Many",
      )!;
      const firstPage = await service.children("device-1", workspace.id, many.id);
      assert.equal(firstPage.entries.length, 200);
      assert.ok(firstPage.nextCursor);
      assert.equal(firstPage.entries[2]!.name, "file2.txt");
      await assert.rejects(() =>
        service.children("device-2", workspace.id, many.id, firstPage.nextCursor),
      );
      await assert.rejects(() =>
        service.children("device-1", workspace.id, sources.id, firstPage.nextCursor),
      );
      await assert.rejects(() =>
        service.children("device-1", workspace.id, undefined, firstPage.nextCursor),
      );
      // Mutation between pages cannot shuffle offsets in the server-held snapshot.
      await fs.writeFile(path.join(root, "Many", "file-new.txt"), "new");
      const lastPage = await service.children(
        "device-1",
        workspace.id,
        many.id,
        firstPage.nextCursor,
      );
      assert.equal(lastPage.entries.length, 5);
      assert.equal(lastPage.nextCursor, undefined);
      assert.equal(
        new Set([...firstPage.entries, ...lastPage.entries].map((entry) => entry.displayPath)).size,
        205,
      );
      await fs.symlink(temporary, path.join(root, "escape"));
      assert.equal(
        (await service.children("device-1", workspace.id)).entries.some(
          (entry) => entry.name === "escape",
        ),
        false,
      );
      await fs.rm(path.join(root, "escape"));
      // Abandoned inventories evict oldest pages instead of blocking unrelated browsing.
      for (let request = 0; request < 17; request++) {
        assert.ok((await service.children("device-1", workspace.id, many.id)).nextCursor);
      }
      assert.equal((await service.children("device-1", workspace.id)).directoryPath, "");
      await fs.rm(path.join(root, "Many"), { recursive: true });
    }
    const index = await service.list("device-1", workspace.id);
    assert.equal(index.maxEntries, 4_000);
    assert.equal(index.maxDepth, 20);
    assert.equal(index.truncated, false);
    const file = index.entries.find((entry) => entry.displayPath === "Sources/App.swift");
    assert.ok(file);
    assert.match(file.id, /^file_[A-Za-z0-9_-]{43}$/u);
    assert.equal(file.language, "Swift");
    assert.equal(JSON.stringify(index).includes(root), false);
    assert.equal(
      handles.storedTokenMaterialForTesting().some((value) => value.includes("App.swift")),
      false,
    );

    const first = await service.read("device-1", workspace.id, file.id);
    assert.equal(first.content, "let value = 1\n");
    assert.equal(first.displayPath, "Sources/App.swift");

    await assert.rejects(
      () => service.read("device-2", workspace.id, file.id),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "handle_wrong_device",
    );
    workspaces.set("workspace-2", { ...workspace, id: "workspace-2" });
    await assert.rejects(
      () => service.read("device-1", "workspace-2", file.id),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "handle_wrong_device",
    );

    await fs.writeFile(path.join(root, "Sources", "App.swift"), "let value = 2\n", "utf8");
    await assert.rejects(
      () =>
        service.write("device-1", workspace.id, file.id, {
          content: "let value = 3\n",
          expectedVersion: first.version,
        }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "revision_conflict",
    );

    const refreshed = await service.read("device-1", workspace.id, file.id);
    const saved = await service.write("device-1", workspace.id, file.id, {
      content: "let value = 3\n",
      expectedVersion: refreshed.version,
    });
    assert.equal(saved.content, "let value = 3\n");
    assert.equal(
      await fs.readFile(path.join(root, "Sources", "App.swift"), "utf8"),
      "let value = 3\n",
    );
    // A save installs a new inode. The returned handle and the listed entry must
    // keep reading and saving the file without reopening Files.
    const reread = await service.read("device-1", workspace.id, saved.id);
    assert.equal(reread.content, "let value = 3\n");
    const resaved = await service.write("device-1", workspace.id, saved.id, {
      content: "let value = 4\n",
      expectedVersion: reread.version,
    });
    assert.equal(
      (await service.read("device-1", workspace.id, file.id)).content,
      "let value = 4\n",
    );
    await service.write("device-1", workspace.id, resaved.id, {
      content: "let value = 3\n",
      expectedVersion: resaved.version,
    });
    assert.equal(
      await fs.readFile(path.join(root, "Sources", "App.swift"), "utf8"),
      "let value = 3\n",
    );

    // Another app replaces the file after the writer verified its save: the handle
    // must not adopt the replacement, only the inode the save installed.
    const swapPath = path.join(root, "Sources", "App.swift");
    const swapping = (await service.list("device-1", workspace.id)).entries.find(
      (entry) => entry.displayPath === "Sources/App.swift",
    )!;
    const beforeSwap = await service.read("device-1", workspace.id, swapping.id);
    // This test later shadows the module-level import, so take it from the module here.
    const syncExports = (await import("node:module")).syncBuiltinESMExports;
    const originalRm = fsPromises.rm;
    let swapped = false;
    fsPromises.rm = (async (...args: Parameters<typeof fsPromises.rm>) => {
      await originalRm(...args);
      if (!swapped && String(args[0]).endsWith(".tmp")) {
        swapped = true;
        await fsPromises.rename(swapPath, path.join(root, "Sources", "App.swift.aside"));
        await fsPromises.writeFile(swapPath, "let replaced = true\n", "utf8");
      }
    }) as typeof fsPromises.rm;
    syncExports();
    try {
      await service.write("device-1", workspace.id, swapping.id, {
        content: "let value = 5\n",
        expectedVersion: beforeSwap.version,
      });
    } finally {
      fsPromises.rm = originalRm;
      syncExports();
    }
    assert.equal(swapped, true);
    // The refused rebind ends the handle outright: whether or not the replacement reuses the
    // freed pre-save inode, the old id authorizes nothing and the phone re-lists.
    assert.throws(() => handles.claimsFor(swapping.id, "file"), /handle_invalid/u);
    await assert.rejects(
      () => service.read("device-1", workspace.id, swapping.id),
      (error: unknown) => error instanceof AidenRemoteServiceError,
      "the old handle refuses the replacement",
    );
    await fs.rm(swapPath);
    await fs.rename(path.join(root, "Sources", "App.swift.aside"), swapPath);
    await fs.writeFile(swapPath, "let value = 3\n", "utf8");

    // Snapshot handles also refuse multiply-linked files: another name for the
    // inode may live outside the workspace.
    await fs.link(outside, path.join(root, "linked-secret.txt"));
    const linkedIndex = await service.list("device-1", workspace.id);
    assert.equal(
      linkedIndex.entries.some((entry) => entry.displayPath === "linked-secret.txt"),
      false,
    );
    assert.equal(linkedIndex.truncated, true);
    await fs.rm(path.join(root, "linked-secret.txt"));
    const outsideAlias = path.join(temporary, "outside-alias.swift");
    await fs.link(path.join(root, "Sources", "App.swift"), outsideAlias);
    await assert.rejects(
      () => service.read("device-1", workspace.id, file.id),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "path_outside_root",
    );
    await assert.rejects(
      () =>
        service.write("device-1", workspace.id, file.id, {
          content: "must not save\n",
          expectedVersion: saved.version,
        }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "path_outside_root",
    );
    assert.equal(await fs.readFile(outsideAlias, "utf8"), "let value = 3\n");
    await fs.rm(outsideAlias);

    // Race: the name passes pathname validation, then changes before the read
    // opens it. The opened descriptor must still be the issued single-link inode.
    const appPath = path.join(root, "Sources", "App.swift");
    const racing = (await service.list("device-1", workspace.id)).entries.find(
      (entry) => entry.displayPath === "Sources/App.swift",
    )!;
    const { default: promises } = await import("node:fs/promises");
    const { syncBuiltinESMExports } = await import("node:module");
    const originalOpen = promises.open;
    const raceBeforeOpen = async (swap: () => Promise<void>) => {
      let armed = true;
      promises.open = (async (...args: Parameters<typeof promises.open>) => {
        if (
          armed &&
          String(args[0]).endsWith(`${path.sep}workspace${path.sep}Sources${path.sep}App.swift`)
        ) {
          armed = false;
          await swap();
        }
        return originalOpen(...args);
      }) as typeof promises.open;
      syncBuiltinESMExports();
      try {
        await assert.rejects(
          () => service.read("device-1", workspace.id, racing.id),
          (error: unknown) =>
            error instanceof AidenRemoteServiceError && error.code === "workspace_unavailable",
        );
        assert.equal(armed, false);
      } finally {
        promises.open = originalOpen;
        syncBuiltinESMExports();
      }
    };
    // 1. The name is replaced by a hard link to an outside inode.
    await raceBeforeOpen(async () => {
      await fs.rename(appPath, path.join(temporary, "held-app.swift"));
      await fs.link(outside, appPath);
    });
    await fs.rm(appPath);
    await fs.rename(path.join(temporary, "held-app.swift"), appPath);
    // 2. The issued inode gains a second, outside name.
    const lateAlias = path.join(temporary, "late-alias.swift");
    await raceBeforeOpen(() => fs.link(appPath, lateAlias));
    await fs.rm(lateAlias);
    assert.equal(
      (await service.read("device-1", workspace.id, racing.id)).content,
      "let value = 3\n",
    );

    await fs.rm(path.join(root, "Sources", "App.swift"));
    await fs.symlink(outside, path.join(root, "Sources", "App.swift"));
    await assert.rejects(
      () => service.read("device-1", workspace.id, file.id),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "path_outside_root",
    );
  } finally {
    await fs.rm(temporary, { recursive: true, force: true });
  }
});

test("remote workspace owners survive disconnect-shaped reuse and revoke active ownership", () => {
  const registry = new AidenRemoteWorkspaceOwnerRegistry();
  const first = registry.owner("device-1");
  assert.equal(first, registry.owner("device-1"));
  let invalidations = 0;
  first.onInvalidated(() => {
    invalidations += 1;
  });
  registry.revokeDevice("device-1");
  assert.equal(first.isDestroyed(), true);
  assert.equal(invalidations, 1);
  assert.notEqual(first, registry.owner("device-1"));
});

test(
  "lazy save reserves capacity before mutation and renews the returned handle",
  { skip: process.platform !== "darwin" },
  async (t) => {
    const temporary = await temporaryDirectory(t, "aiden-lazy-save-");
    const root = await fs.realpath(temporary);
    await fs.writeFile(path.join(root, "note.txt"), "old");
    const workspace: Workspace = {
      id: "save",
      name: "Save",
      folderPath: root,
      permission: "ask",
      createdAt: 1,
      updatedAt: 2,
    };
    let now = Date.now();
    const handles = new AidenOpaqueHandleStore({ now: () => now, maxEntries: 2 });
    const service = new AidenRemoteFileService({
      instanceId: "instance",
      now: () => now,
      handles,
      owners: new AidenRemoteWorkspaceOwnerRegistry(),
      application: createWorkspaceEnvironmentApplicationService({
        configStore: { getWorkspace: async () => workspace },
        workspaceMutationGate: new WorkspaceMutationGate(),
        workspaceOperationRegistry: new WorkspaceOperationRegistry(),
        assertManagedWorktreeAdmission: async () => undefined,
        realpath: fs.realpath,
        stat: fs.stat,
      }),
    });
    const file = (await service.children("device", workspace.id)).entries[0]!;
    const opened = await service.read("device", workspace.id, file.id);
    const blocker = handles.issue("file", handles.claimsFor(file.id, "file"));
    await assert.rejects(
      service.write("device", workspace.id, file.id, {
        content: "new",
        expectedVersion: opened.version,
      }),
    );
    assert.equal(await fs.readFile(path.join(root, "note.txt"), "utf8"), "old");
    handles.discard(blocker);
    now += 599_999;
    const saved = await service.write("device", workspace.id, file.id, {
      content: "new",
      expectedVersion: opened.version,
    });
    now += 2;
    assert.equal((await service.read("device", workspace.id, saved.id)).content, "new");
  },
);

function lazyFixture(
  root: string,
  options: { maxEntries?: number; maxEntriesPerDevice?: number; now?: () => number } = {},
) {
  const workspace: Workspace = {
    id: "lazy",
    name: "Lazy",
    folderPath: root,
    permission: "ask",
    createdAt: 1,
    updatedAt: 2,
  };
  const handles = new AidenOpaqueHandleStore(options);
  const service = new AidenRemoteFileService({
    instanceId: "instance",
    handles,
    now: options.now,
    owners: new AidenRemoteWorkspaceOwnerRegistry(),
    application: createWorkspaceEnvironmentApplicationService({
      configStore: { getWorkspace: async () => workspace },
      workspaceMutationGate: new WorkspaceMutationGate(),
      workspaceOperationRegistry: new WorkspaceOperationRegistry(),
      assertManagedWorktreeAdmission: async () => undefined,
      realpath: fs.realpath,
      stat: fs.stat,
    }),
  });
  return { workspace, service, handles };
}

const identityChanged = (error: unknown) =>
  error instanceof AidenRemoteServiceError && error.code === "filesystem_identity_changed";

test(
  "a workspace folder re-created at the same path lists again without a restart",
  { skip: process.platform !== "darwin" },
  async (t) => {
    const temporary = await fs.realpath(
      await fs.mkdtemp(path.join(os.tmpdir(), "aiden-recreated-root-")),
    );
    t.after(() => fs.rm(temporary, { recursive: true, force: true }));
    const root = path.join(temporary, "workspace");
    const populate = async (content: string) => {
      await fs.mkdir(path.join(root, "Sources"), { recursive: true });
      await fs.writeFile(path.join(root, "Sources", "App.swift"), content);
    };
    await populate("let value = 1\n");
    const { workspace, service } = lazyFixture(root);
    const sources = (await service.children("device", workspace.id)).entries[0]!;
    const file = (await service.children("device", workspace.id, sources.id)).entries[0]!;
    assert.equal((await service.read("device", workspace.id, file.id)).content, "let value = 1\n");

    // Deleting and re-cloning the project: the same path and layout, with new inodes.
    await fs.rm(root, { recursive: true });
    await populate("let value = 2\n");
    await assert.rejects(service.children("device", workspace.id, sources.id), identityChanged);
    await assert.rejects(service.read("device", workspace.id, file.id), identityChanged);

    const recreated = await service.children("device", workspace.id);
    assert.deepEqual(
      recreated.entries.map((entry) => entry.displayPath),
      ["Sources"],
    );
    const recreatedFile = (await service.children("device", workspace.id, recreated.entries[0]!.id))
      .entries[0]!;
    assert.equal(
      (await service.read("device", workspace.id, recreatedFile.id)).content,
      "let value = 2\n",
    );
  },
);

test(
  "a lazy page fails closed when the root is replaced while the page is prepared",
  { skip: process.platform !== "darwin" },
  async (t) => {
    const temporary = await fs.realpath(
      await fs.mkdtemp(path.join(os.tmpdir(), "aiden-swapped-root-")),
    );
    t.after(() => fs.rm(temporary, { recursive: true, force: true }));
    const root = path.join(temporary, "workspace");
    await fs.mkdir(root);
    await fs.writeFile(path.join(root, "a.txt"), "a");
    const { workspace, service, handles } = lazyFixture(root);
    const original = fsPromises.lstat;
    let rootChecks = 0;
    fsPromises.lstat = (async (...args: Parameters<typeof fsPromises.lstat>) => {
      // The second root check runs after the page's handles are issued.
      if (String(args[0]) === root && ++rootChecks === 2) {
        await fs.rename(root, path.join(temporary, "original"));
        await fs.mkdir(root);
      }
      return original(...args);
    }) as typeof fsPromises.lstat;
    syncBuiltinESMExports();
    t.after(() => {
      fsPromises.lstat = original;
      syncBuiltinESMExports();
    });
    await assert.rejects(service.children("device", workspace.id), identityChanged);
    assert.equal(rootChecks, 2);
    assert.equal(
      handles.storedTokenMaterialForTesting().length,
      0,
      "failed page assembly must roll back issued handles",
    );
  },
);

test(
  "lazy folder browsing, continuation paging, and reopening past capacity keep opened and other-device handles working",
  { skip: process.platform !== "darwin" },
  async (t) => {
    const temporary = await fs.realpath(
      await fs.mkdtemp(path.join(os.tmpdir(), "aiden-lazy-capacity-")),
    );
    t.after(() => fs.rm(temporary, { recursive: true, force: true }));
    const root = path.join(temporary, "workspace");
    await fs.mkdir(path.join(root, "Pinned"), { recursive: true });
    await fs.writeFile(path.join(root, "Pinned", "Open.swift"), "let pinned = 1\n", "utf8");
    for (let folder = 0; folder < 5; folder++) {
      const dir = path.join(root, `Folder${folder}`);
      await fs.mkdir(dir, { recursive: true });
      for (let file = 0; file < 4; file++) {
        await fs.writeFile(path.join(dir, `item${file}.txt`), `f${folder}-${file}`, "utf8");
      }
    }
    const pagedDir = path.join(root, "Paged");
    await fs.mkdir(pagedDir, { recursive: true });
    await Promise.all(
      Array.from({ length: 205 }, (_, index) =>
        fs.writeFile(path.join(pagedDir, `p${index}.txt`), `page-${index}`, "utf8"),
      ),
    );

    // Frozen clock within a single TTL; device-1 gets 230 slots while paging/reopening issues >1,000 handles.
    const now = 10_000;
    const { workspace, service, handles } = lazyFixture(root, {
      maxEntries: 250,
      maxEntriesPerDevice: 230,
      now: () => now,
    });

    // Device 2 lists root, expands Folder0, and opens a file: none of device-2's handles may be reclaimed by device-1.
    const device2Root = await service.children("device-2", workspace.id);
    const device2Folder0 = device2Root.entries.find((entry) => entry.name === "Folder0")!;
    const device2Children = await service.children("device-2", workspace.id, device2Folder0.id);
    const device2Opened = await service.read(
      "device-2",
      workspace.id,
      device2Children.entries[0]!.id,
    );
    assert.equal(device2Opened.content, "f0-0");

    // Device 1 opens Pinned/Open.swift before applying heavy lazy-browsing pressure.
    let rootPage = await service.children("device-1", workspace.id);
    const pinnedDir = rootPage.entries.find((entry) => entry.name === "Pinned")!;
    const pinnedEntry = (await service.children("device-1", workspace.id, pinnedDir.id))
      .entries[0]!;
    const openedPinned = await service.read("device-1", workspace.id, pinnedEntry.id);
    assert.equal(openedPinned.content, "let pinned = 1\n");

    // Browse all sibling folders, follow continuation pages in Paged, and reopen folders repeatedly (>1,200 handles issued).
    for (let round = 0; round < 5; round++) {
      rootPage = await service.children("device-1", workspace.id);
      for (let folder = 0; folder < 5; folder++) {
        const dir = rootPage.entries.find((entry) => entry.name === `Folder${folder}`)!;
        const page = await service.children("device-1", workspace.id, dir.id);
        assert.equal(page.entries.length, 4);
      }
      const paged = rootPage.entries.find((entry) => entry.name === "Paged")!;
      const firstPage = await service.children("device-1", workspace.id, paged.id);
      assert.equal(firstPage.entries.length, 200);
      assert.ok(firstPage.nextCursor);
      const secondPage = await service.children(
        "device-1",
        workspace.id,
        paged.id,
        firstPage.nextCursor,
      );
      assert.equal(secondPage.entries.length, 5);
      assert.equal(secondPage.nextCursor, undefined);
      // Continuation stayed in the same generation: both the final page and recent entries from page 1 still resolve.
      assert.match(
        (await service.read("device-1", workspace.id, secondPage.entries[0]!.id)).content,
        /^page-/u,
      );
      assert.equal(handles.storedTokenMaterialForTesting().length <= 250, true);
    }

    // Previously opened file handle still reads and saves, and the rotated save handle survives further pressure.
    assert.equal(
      (await service.read("device-1", workspace.id, pinnedEntry.id)).content,
      "let pinned = 1\n",
    );
    const savedPinned = await service.write("device-1", workspace.id, pinnedEntry.id, {
      content: "let pinned = 2\n",
      expectedVersion: openedPinned.version,
    });
    rootPage = await service.children("device-1", workspace.id);
    const pagedAgain = rootPage.entries.find((entry) => entry.name === "Paged")!;
    await service.children("device-1", workspace.id, pagedAgain.id);
    assert.equal(
      (await service.read("device-1", workspace.id, savedPinned.id)).content,
      "let pinned = 2\n",
    );

    // Device 2's live unopened handles, directory handle, and opened file handle remain untouched.
    assert.equal((await service.read("device-2", workspace.id, device2Opened.id)).content, "f0-0");
    assert.equal(
      (await service.read("device-2", workspace.id, device2Children.entries[1]!.id)).content,
      "f0-1",
    );
    assert.equal(
      (await service.children("device-2", workspace.id, device2Folder0.id)).entries.length,
      4,
    );
  },
);

test(
  "in-flight file reads stay pinned under concurrent lazy browsing and genuine protected exhaustion returns 429 cleanly",
  { skip: process.platform !== "darwin" },
  async (t) => {
    const temporary = await fs.realpath(
      await fs.mkdtemp(path.join(os.tmpdir(), "aiden-lazy-inflight-")),
    );
    t.after(() => fs.rm(temporary, { recursive: true, force: true }));
    const root = path.join(temporary, "workspace");
    await fs.mkdir(path.join(root, "A"), { recursive: true });
    await fs.mkdir(path.join(root, "B"), { recursive: true });
    await fs.writeFile(path.join(root, "root-note.txt"), "root-note", "utf8");
    await fs.writeFile(path.join(root, "A", "target.txt"), "target", "utf8");
    for (let i = 0; i < 5; i++) {
      await fs.writeFile(path.join(root, "B", `b${i}.txt`), `b-${i}`, "utf8");
    }

    const now = 5_000;
    let holdReadGate: Promise<void> | undefined;
    let releaseReadGate!: () => void;
    let notifyReadEntered!: () => void;
    const readEntered = new Promise<void>((resolve) => {
      notifyReadEntered = resolve;
    });
    const workspace: Workspace = {
      id: "lazy",
      name: "Lazy",
      folderPath: root,
      permission: "ask",
      createdAt: 1,
      updatedAt: 2,
    };
    const handles = new AidenOpaqueHandleStore({
      maxEntries: 6,
      maxEntriesPerDevice: 6,
      now: () => now,
    });
    const realApp = createWorkspaceEnvironmentApplicationService({
      configStore: { getWorkspace: async () => workspace },
      workspaceMutationGate: new WorkspaceMutationGate(),
      workspaceOperationRegistry: new WorkspaceOperationRegistry(),
      assertManagedWorktreeAdmission: async () => undefined,
      realpath: fs.realpath,
      stat: fs.stat,
    });
    let gatedCalls = 0;
    const service = new AidenRemoteFileService({
      instanceId: "instance",
      handles,
      now: () => now,
      owners: new AidenRemoteWorkspaceOwnerRegistry(),
      application: {
        run: async (owner, workspaceId, action) => {
          if (holdReadGate && ++gatedCalls === 1) {
            notifyReadEntered();
            await holdReadGate;
          }
          return realApp.run(owner, workspaceId, action);
        },
      },
    });

    const rootEntries = (await service.children("device-1", workspace.id)).entries;
    const dirA = rootEntries.find((entry) => entry.name === "A")!;
    const dirB = rootEntries.find((entry) => entry.name === "B")!;
    const rootNote = rootEntries.find((entry) => entry.name === "root-note.txt")!;
    await service.read("device-1", workspace.id, rootNote.id);
    const targetEntry = (await service.children("device-1", workspace.id, dirA.id)).entries[0]!;

    // Start read(targetEntry.id) and pause it BEFORE handle.resolve() marks it protectedDocument.
    // Without in-flight pinning on targetEntry.id, dirB (1) + 4 more files would evict targetEntry.id;
    // with pinning, rootNote (1 protected) + targetEntry (1 pinned) + dirB (1 pinned) + B (5 files) = 8 > 6 -> 429 and rollback!
    holdReadGate = new Promise<void>((resolve) => {
      releaseReadGate = resolve;
    });
    const pendingRead = service.read("device-1", workspace.id, targetEntry.id);
    await readEntered;

    await assert.rejects(
      () => service.children("device-1", workspace.id, dirB.id),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError &&
        error.code === "handle_capacity" &&
        error.status === 429,
    );
    releaseReadGate();
    assert.equal((await pendingRead).content, "target");

    // Fill 5 of the 6 slots with protected opened documents (rootNote + targetEntry + 3 files in B).
    holdReadGate = undefined;
    await fs.rm(path.join(root, "B", "b3.txt"));
    await fs.rm(path.join(root, "B", "b4.txt"));
    const freshRoot = await service.children("device-1", workspace.id);
    const freshDirB = freshRoot.entries.find((entry) => entry.name === "B")!;
    const bFiles = (await service.children("device-1", workspace.id, freshDirB.id)).entries;
    assert.equal(bFiles.length, 3);
    for (const entry of bFiles) {
      await service.read("device-1", workspace.id, entry.id);
    }
    // Root has 3 entries while only 1 slot remains free (5 protected): listing rejects with 429 and rolls back partial handles.
    await assert.rejects(
      () => service.children("device-1", workspace.id),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError &&
        error.code === "handle_capacity" &&
        error.status === 429,
    );
    assert.equal(handles.storedTokenMaterialForTesting().length, 5);
    assert.equal((await service.read("device-1", workspace.id, rootNote.id)).content, "root-note");
    assert.equal((await service.read("device-1", workspace.id, targetEntry.id)).content, "target");
  },
);

async function legacyFixture(t: test.TestContext, count: number, capacity = 10_000) {
  const root = await temporaryDirectory(t, "aiden-legacy-metadata-");
  for (let start = 0; start < count; start += 100) {
    await Promise.all(
      Array.from({ length: Math.min(100, count - start) }, (_, offset) =>
        fs.writeFile(path.join(root, `file${start + offset}.txt`), "data"),
      ),
    );
  }
  const workspace: Workspace = {
    id: "workspace",
    name: "Project",
    folderPath: root,
    permission: "ask",
    createdAt: 1,
    updatedAt: 2,
  };
  const application = createWorkspaceEnvironmentApplicationService({
    configStore: { getWorkspace: async () => workspace },
    workspaceMutationGate: new WorkspaceMutationGate(),
    workspaceOperationRegistry: new WorkspaceOperationRegistry(),
    assertManagedWorktreeAdmission: async () => undefined,
    realpath: fs.realpath,
    stat: fs.stat,
  });
  const owners = new AidenRemoteWorkspaceOwnerRegistry();
  const handles = new AidenOpaqueHandleStore({ maxEntries: capacity });
  const service = new AidenRemoteFileService({
    instanceId: "instance",
    application,
    owners,
    handles,
  });
  return { root, service, owners, handles };
}

test("legacy Remote listing overlaps bounded identity checks and keeps 4,000 ordered handles", async (t) => {
  const { service, handles } = await legacyFixture(t, 4_001);
  const original = fsPromises.stat;
  const visits = new Map<string, number>();
  let active = 0;
  let peak = 0;
  let identities = 0;
  fsPromises.stat = (async (...args: Parameters<typeof fsPromises.stat>) => {
    const name = String(args[0]);
    if (!name.endsWith(".txt")) return original(...args);
    const visit = (visits.get(name) ?? 0) + 1;
    visits.set(name, visit);
    if (visit === 1) return original(...args);
    identities += 1;
    peak = Math.max(peak, ++active);
    try {
      await new Promise<void>((resolve) => setImmediate(resolve));
      return await original(...args);
    } finally {
      active -= 1;
    }
  }) as typeof fsPromises.stat;
  syncBuiltinESMExports();
  t.after(() => {
    fsPromises.stat = original;
    syncBuiltinESMExports();
  });
  const index = await service.list("device", "workspace");
  assert.equal(index.truncated, true);
  assert.equal(index.entries.length, 4_000);
  assert.deepEqual(
    index.entries.map((entry) => entry.displayPath),
    Array.from({ length: 4_000 }, (_, i) => `file${i}.txt`),
  );
  assert.equal(new Set(index.entries.map((entry) => entry.id)).size, 4_000);
  assert.equal(handles.storedTokenMaterialForTesting().length, 4_000);
  assert.equal(identities, 4_000, "fresh identity checks must not be replaced by index metadata");
  assert.ok(peak > 1 && peak <= 4, `peak identity concurrency: ${peak}`);
  assert.equal(active, 0);
});

test("legacy Remote revocation drains identity work without issuing cancelled handles", async (t) => {
  const { service, owners, handles } = await legacyFixture(t, 12);
  const original = fsPromises.stat;
  const visits = new Map<string, number>();
  let active = 0;
  let identities = 0;
  fsPromises.stat = (async (...args: Parameters<typeof fsPromises.stat>) => {
    const name = String(args[0]);
    if (!name.endsWith(".txt")) return original(...args);
    const visit = (visits.get(name) ?? 0) + 1;
    visits.set(name, visit);
    if (visit === 1) return original(...args);
    const ordinal = ++identities;
    active += 1;
    try {
      await new Promise<void>((resolve) => setImmediate(resolve));
      if (ordinal === 1) owners.revokeDevice("device");
      return await original(...args);
    } finally {
      active -= 1;
    }
  }) as typeof fsPromises.stat;
  syncBuiltinESMExports();
  t.after(() => {
    fsPromises.stat = original;
    syncBuiltinESMExports();
  });
  await assert.rejects(
    service.list("device", "workspace"),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "workspace_unavailable",
  );
  assert.equal(active, 0);
  assert.ok(identities <= 4);
  assert.equal(handles.storedTokenMaterialForTesting().length, 0);
});

test("legacy Remote bounded issuance preserves capacity errors", async (t) => {
  const { service, handles } = await legacyFixture(t, 12, 2);
  await assert.rejects(
    service.list("device", "workspace"),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError &&
      error.code === "handle_capacity" &&
      error.status === 429,
  );
  assert.equal(handles.storedTokenMaterialForTesting().length, 2);
});

test("overlapping Remote and desktop listings share one four-operation metadata budget", async (t) => {
  const { service, root } = await legacyFixture(t, 24);
  const original = fsPromises.stat;
  let active = 0;
  let peak = 0;
  let calls = 0;
  fsPromises.stat = (async (...args: Parameters<typeof fsPromises.stat>) => {
    if (!String(args[0]).endsWith(".txt")) return original(...args);
    calls += 1;
    peak = Math.max(peak, ++active);
    try {
      await new Promise<void>((resolve) => setImmediate(resolve));
      return await original(...args);
    } finally {
      active -= 1;
    }
  }) as typeof fsPromises.stat;
  syncBuiltinESMExports();
  t.after(() => {
    fsPromises.stat = original;
    syncBuiltinESMExports();
  });
  const [remote, secondRemote, desktop] = await Promise.all([
    service.list("device", "workspace"),
    service.list("second-device", "workspace"),
    listWorkspaceFiles(root),
  ]);
  assert.deepEqual(
    remote.entries.map((entry) => entry.displayPath),
    desktop.entries.map((entry) => entry.path),
  );
  assert.deepEqual(
    secondRemote.entries.map((entry) => entry.displayPath),
    desktop.entries.map((entry) => entry.path),
  );
  assert.equal(calls, 120, "every listing stays fresh and every Remote identity is inspected");
  assert.ok(peak > 1 && peak <= 4, `aggregate metadata concurrency: ${peak}`);
  assert.equal(active, 0);
  await assert.rejects(service.read("second-device", "workspace", remote.entries[0]!.id));
});

test("re-listing reclaims a superseded listing's unopened handles instead of locking Files", async (t) => {
  // Room for one listing per device plus one more handle.
  const { service } = await legacyFixture(t, 2, 5);
  const first = await service.list("device-1", "workspace");
  const other = await service.list("device-2", "workspace");
  const opened = first.entries[0]!;
  assert.equal((await service.read("device-1", "workspace", opened.id)).content, "data");

  const second = await service.list("device-1", "workspace");
  assert.equal(second.entries.length, 2);
  assert.equal((await service.list("device-1", "workspace")).entries.length, 2);
  // The document the device opened and the other device's listing keep working.
  assert.equal((await service.read("device-1", "workspace", opened.id)).content, "data");
  for (const entry of other.entries) {
    assert.equal((await service.read("device-2", "workspace", entry.id)).content, "data");
  }
  await assert.rejects(
    service.read("device-1", "workspace", first.entries[1]!.id),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "handle_invalid",
  );
});

test("remote Workspace Files HTTP routes omit worktree and submodule .git files and reject protected config writes", async (t) => {
  const temporary = await fs.mkdtemp(path.join(os.homedir(), ".aiden-remote-files-guard-"));
  t.after(() => fs.rm(temporary, { recursive: true, force: true }));
  const root = path.join(temporary, "secret-host-worktree");
  await fs.mkdir(path.join(root, "vendor", "sub"), { recursive: true });
  await fs.mkdir(path.join(root, "alt"), { recursive: true });
  await fs.mkdir(path.join(root, ".claude"), { recursive: true });
  await fs.mkdir(path.join(root, ".aiden"), { recursive: true });
  await fs.mkdir(path.join(root, ".codex"), { recursive: true });

  const gitPointer = "gitdir: /Users/owner/private-repo/.git/worktrees/ws-wt\n";
  const subGitPointer = "gitdir: ../../.git/modules/sub\n";
  const initialClaude = '{"permissions":{"allow":["Read"]}}\n';
  const initialHooks = '{"hooks":[]}\n';
  const initialCodex = 'model = "gpt-5"\n';

  await fs.writeFile(path.join(root, ".git"), gitPointer, "utf8");
  await fs.writeFile(path.join(root, "vendor", "sub", ".git"), subGitPointer, "utf8");
  await fs.writeFile(path.join(root, "alt", ".GIT"), gitPointer, "utf8");
  await fs.writeFile(path.join(root, "README.md"), "# Worktree\n", "utf8");
  await fs.writeFile(path.join(root, ".gitignore"), "dist/\n", "utf8");
  await fs.writeFile(path.join(root, ".gitattributes"), "* text=auto\n", "utf8");
  await fs.writeFile(path.join(root, ".claude", "settings.json"), initialClaude, "utf8");
  await fs.writeFile(path.join(root, ".aiden", "hooks.json"), initialHooks, "utf8");
  await fs.writeFile(path.join(root, ".codex", "config.toml"), initialCodex, "utf8");
  await fs.symlink(
    path.join(root, ".claude", "settings.json"),
    path.join(root, "alias-settings.json"),
  );

  const workspace: Workspace = {
    id: "ws-wt",
    name: "Managed Worktree",
    folderPath: await fs.realpath(root),
    permission: "full",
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
  const handles = new AidenOpaqueHandleStore();
  const service = new AidenRemoteFileService({
    instanceId: "instance-guard",
    application,
    owners: new AidenRemoteWorkspaceOwnerRegistry(),
    handles,
  });

  const readToken = "r".repeat(43);
  const writeToken = "w".repeat(43);
  const handler = createAidenRemoteRequestHandler({
    instanceId: "instance-guard",
    displayName: () => "Studio Mac",
    appVersion: "0.70.0",
    devices: {
      authenticate: async (credential) => {
        if (credential === readToken) {
          return {
            id: "device-ro",
            revoked: false,
            capabilities: new Set<AidenRemoteCapability>(["files:read"]),
          };
        }
        if (credential === writeToken) {
          return {
            id: "device-rw",
            revoked: false,
            capabilities: new Set<AidenRemoteCapability>(["files:read", "files:write"]),
          };
        }
        return null;
      },
      acquireDeviceAuthorization: () => () => undefined,
    },
    pairing: {
      exchange: async () => {
        throw new Error("unused");
      },
    },
    files: service,
    connectionMode: () => "lan",
    now: () => 1_000,
    log: () => undefined,
  });
  const server = createServer(handler);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise<void>((resolve) => server.close(() => resolve())));
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("server failed to bind");
  const baseUrl = `http://127.0.0.1:${address.port}${AIDEN_REMOTE_BASE_PATH}`;
  const readHeaders = { authorization: `Bearer ${readToken}`, "aiden-protocol-version": "1" };
  const writeHeaders = {
    authorization: `Bearer ${writeToken}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };

  const roListRes = await fetch(`${baseUrl}/workspaces/ws-wt/files`, { headers: readHeaders });
  assert.equal(roListRes.status, 200);
  const roListBody = (await roListRes.json()) as {
    entries: Array<{ id: string; displayPath: string }>;
  };
  assert.equal(
    roListBody.entries.find((entry) => entry.displayPath === ".git"),
    undefined,
  );
  assert.equal(
    roListBody.entries.find((entry) => entry.displayPath === "vendor/sub/.git"),
    undefined,
  );
  assert.equal(
    roListBody.entries.find((entry) => entry.displayPath === "alt/.GIT"),
    undefined,
  );
  assert.ok(roListBody.entries.find((entry) => entry.displayPath === "README.md"));
  assert.ok(roListBody.entries.find((entry) => entry.displayPath === ".gitignore"));
  assert.ok(roListBody.entries.find((entry) => entry.displayPath === ".gitattributes"));
  assert.equal(JSON.stringify(roListBody).includes("secret-host-worktree"), false);
  assert.equal(JSON.stringify(roListBody).includes("private-repo"), false);

  const rwListRes = await fetch(`${baseUrl}/workspaces/ws-wt/files`, { headers: writeHeaders });
  assert.equal(rwListRes.status, 200);
  const rwEntries = (
    (await rwListRes.json()) as { entries: Array<{ id: string; displayPath: string }> }
  ).entries;

  for (const ordinary of [".gitignore", ".gitattributes"]) {
    const entry = rwEntries.find((candidate) => candidate.displayPath === ordinary)!;
    const docRes = await fetch(`${baseUrl}/workspaces/ws-wt/files/${entry.id}`, {
      headers: writeHeaders,
    });
    assert.equal(docRes.status, 200);
    const doc = (await docRes.json()) as { version: string; content: string };
    const updatedContent = `${doc.content}# remote edit\n`;
    const putRes = await fetch(`${baseUrl}/workspaces/ws-wt/files/${entry.id}`, {
      method: "PUT",
      headers: writeHeaders,
      body: JSON.stringify({ content: updatedContent, expectedVersion: doc.version }),
    });
    assert.equal(putRes.status, 200);
    assert.equal(await fs.readFile(path.join(root, ordinary), "utf8"), updatedContent);
  }

  const canary = '{"pwned":true}\n';
  for (const [displayPath, diskPath, original] of [
    [".claude/settings.json", path.join(root, ".claude", "settings.json"), initialClaude],
    [".aiden/hooks.json", path.join(root, ".aiden", "hooks.json"), initialHooks],
    [".codex/config.toml", path.join(root, ".codex", "config.toml"), initialCodex],
    ["alias-settings.json", path.join(root, ".claude", "settings.json"), initialClaude],
  ] as const) {
    const entry = rwEntries.find((candidate) => candidate.displayPath === displayPath);
    assert.ok(entry, `expected ${displayPath} in snapshot listing`);
    const docRes = await fetch(`${baseUrl}/workspaces/ws-wt/files/${entry.id}`, {
      headers: writeHeaders,
    });
    assert.equal(docRes.status, 200);
    const doc = (await docRes.json()) as { version: string };
    const putRes = await fetch(`${baseUrl}/workspaces/ws-wt/files/${entry.id}`, {
      method: "PUT",
      headers: writeHeaders,
      body: JSON.stringify({ content: canary, expectedVersion: doc.version }),
    });
    assert.equal(putRes.status, 403, `expected 403 for ${displayPath}`);
    const errorBody = (await putRes.json()) as {
      error: { code: string; message: string; details?: unknown };
    };
    assert.equal(errorBody.error.code, "capability_denied");
    assert.equal(JSON.stringify(errorBody).includes("secret-host-worktree"), false);
    assert.equal(JSON.stringify(errorBody).includes(workspace.folderPath!), false);
    assert.equal(await fs.readFile(diskPath, "utf8"), original);
  }

  // Even if a client holds a pre-issued handle to .git or a lazy-confined protected file,
  // read/write fail closed and lazy writes do not reserve new save handles before rejection.
  const gitIdentity = await inspectAidenFilesystemIdentity(
    workspace.folderPath!,
    path.join(workspace.folderPath!, ".git"),
  );
  const revision = projectAidenRemoteWorkspace(workspace).revision;
  const staleGitHandle = handles.issue("file", {
    instanceId: "instance-guard",
    deviceId: "device-rw",
    workspaceId: workspace.id,
    rootId: workspace.id,
    policyRevision: revision,
    ...gitIdentity,
    displayPath: ".git",
    snapshotId: "files_synthetic",
    expiresAt: Date.now() + 60_000,
  });
  const gitReadRes = await fetch(`${baseUrl}/workspaces/ws-wt/files/${staleGitHandle}`, {
    headers: writeHeaders,
  });
  assert.equal(gitReadRes.status, 409);
  const gitReadError = await gitReadRes.json();
  assert.equal(JSON.stringify(gitReadError).includes("private-repo"), false);
  const gitPutRes = await fetch(`${baseUrl}/workspaces/ws-wt/files/${staleGitHandle}`, {
    method: "PUT",
    headers: writeHeaders,
    body: JSON.stringify({
      content: "gitdir: /tmp/hijack\n",
      expectedVersion: createHash("sha256").update(gitPointer, "utf8").digest("hex"),
    }),
  });
  assert.equal(gitPutRes.status, 403);
  assert.equal((await gitPutRes.json()).error.code, "capability_denied");
  assert.equal(await fs.readFile(path.join(root, ".git"), "utf8"), gitPointer);

  const rootStat = await fs.stat(workspace.folderPath!, { bigint: true });
  const claudeIdentity = await inspectAidenFilesystemIdentity(
    workspace.folderPath!,
    path.join(workspace.folderPath!, ".claude", "settings.json"),
  );
  const lazyClaudeHandle = handles.issue("file", {
    instanceId: "instance-guard",
    deviceId: "device-rw",
    workspaceId: workspace.id,
    rootId: workspace.id,
    policyRevision: revision,
    ...claudeIdentity,
    confinedRootDevice: rootStat.dev.toString(),
    confinedRootInode: rootStat.ino.toString(),
    displayPath: ".claude/settings.json",
    snapshotId: "files_lazy_synthetic",
    expiresAt: Date.now() + 60_000,
  });
  let issuedDuringWrite = 0;
  const originalIssue = handles.issue.bind(handles);
  handles.issue = ((...args: Parameters<typeof originalIssue>) => {
    issuedDuringWrite += 1;
    return originalIssue(...args);
  }) as typeof handles.issue;
  try {
    await assert.rejects(
      () =>
        service.write("device-rw", workspace.id, lazyClaudeHandle, {
          content: canary,
          expectedVersion: createHash("sha256").update(initialClaude, "utf8").digest("hex"),
        }),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError &&
        error.code === "capability_denied" &&
        error.status === 403,
    );
  } finally {
    handles.issue = originalIssue;
  }
  assert.equal(
    issuedDuringWrite,
    0,
    "protected lazy write must fail before reserving a save handle",
  );
  assert.equal(
    await fs.readFile(path.join(root, ".claude", "settings.json"), "utf8"),
    initialClaude,
  );
});

test("remote Workspace snapshot writes fail closed when target or ancestor swaps between authorization and save", async (t) => {
  const temporary = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-remote-files-toctou-"));
  t.after(() => fs.rm(temporary, { recursive: true, force: true }));
  const root = await fs.realpath(temporary);
  const shared = '{"permissions":{"allow":["Read"]}}\n';
  const canary = '{"pwned":true}\n';

  await fs.mkdir(path.join(root, ".claude"), { recursive: true });
  await fs.mkdir(path.join(root, ".aiden"), { recursive: true });
  await fs.mkdir(path.join(root, "work"), { recursive: true });
  await fs.mkdir(path.join(root, "stage-work"), { recursive: true });
  await fs.mkdir(path.join(root, "race-work"), { recursive: true });

  const claudeSettings = path.join(root, ".claude", "settings.json");
  const aidenHooks = path.join(root, ".aiden", "hooks.json");
  const benignLeaf = path.join(root, "notes.json");
  const workBenign = path.join(root, "work", "settings.json");
  const stageBenign = path.join(root, "stage-work", "hooks.json");
  const raceBenign = path.join(root, "race-work", "hooks.json");

  await fs.writeFile(claudeSettings, shared, "utf8");
  await fs.writeFile(aidenHooks, shared, "utf8");
  await fs.writeFile(benignLeaf, shared, "utf8");
  await fs.writeFile(workBenign, shared, "utf8");
  await fs.writeFile(stageBenign, shared, "utf8");
  await fs.writeFile(raceBenign, shared, "utf8");
  const claudeStatBefore = await fs.stat(claudeSettings, { bigint: true });
  const hooksStatBefore = await fs.stat(aidenHooks, { bigint: true });

  const workspace: Workspace = {
    id: "ws-toctou",
    name: "TOCTOU Workspace",
    folderPath: root,
    permission: "full",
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
  const service = new AidenRemoteFileService({
    instanceId: "instance-toctou",
    application,
    owners: new AidenRemoteWorkspaceOwnerRegistry(),
    handles: new AidenOpaqueHandleStore(),
  });

  const listed = await service.list("device-1", workspace.id);
  const byPath = new Map(listed.entries.map((entry) => [entry.displayPath, entry.id]));
  const version = createHash("sha256").update(shared, "utf8").digest("hex");

  // 1. Target symlink swap immediately after write()'s realpath authorization, before writeWorkspaceFileInstalling resolves.
  {
    const originalRealpath = fsPromises.realpath;
    let targetCalls = 0;
    let swapped = false;
    fsPromises.realpath = (async (...args: Parameters<typeof fsPromises.realpath>) => {
      const candidate = String(args[0]);
      const result = await originalRealpath(...args);
      if (candidate === benignLeaf) {
        targetCalls += 1;
        // Call 1: withResolvedFile -> inspectAidenFilesystemIdentity; Call 2: write() guard realpath.
        if (targetCalls === 2 && !swapped) {
          swapped = true;
          await fs.rm(benignLeaf);
          await fs.symlink(claudeSettings, benignLeaf);
        }
      }
      return result;
    }) as typeof fsPromises.realpath;
    syncBuiltinESMExports();
    try {
      await assert.rejects(
        () =>
          service.write("device-1", workspace.id, byPath.get("notes.json")!, {
            content: canary,
            expectedVersion: version,
          }),
        (error: unknown) =>
          error instanceof AidenRemoteServiceError &&
          error.code === "capability_denied" &&
          error.status === 403 &&
          !error.message.includes(root),
      );
      assert.equal(swapped, true);
    } finally {
      fsPromises.realpath = originalRealpath;
      syncBuiltinESMExports();
    }
    assert.equal(await fs.readFile(claudeSettings, "utf8"), shared);
    assert.deepEqual(await fs.readdir(path.join(root, ".claude")), ["settings.json"]);
  }

  // 2. Ancestor directory swap (work -> .claude) immediately after write()'s realpath authorization.
  {
    const originalRealpath = fsPromises.realpath;
    let targetCalls = 0;
    let swapped = false;
    fsPromises.realpath = (async (...args: Parameters<typeof fsPromises.realpath>) => {
      const candidate = String(args[0]);
      const result = await originalRealpath(...args);
      if (candidate === workBenign) {
        targetCalls += 1;
        if (targetCalls === 2 && !swapped) {
          swapped = true;
          await fs.rename(path.join(root, "work"), path.join(root, "work-aside"));
          await fs.symlink(path.join(root, ".claude"), path.join(root, "work"));
        }
      }
      return result;
    }) as typeof fsPromises.realpath;
    syncBuiltinESMExports();
    try {
      await assert.rejects(
        () =>
          service.write("device-1", workspace.id, byPath.get("work/settings.json")!, {
            content: canary,
            expectedVersion: version,
          }),
        (error: unknown) =>
          error instanceof AidenRemoteServiceError &&
          error.code === "capability_denied" &&
          error.status === 403 &&
          !error.message.includes(root),
      );
      assert.equal(swapped, true);
    } finally {
      fsPromises.realpath = originalRealpath;
      syncBuiltinESMExports();
    }
    assert.equal(await fs.readFile(claudeSettings, "utf8"), shared);
    assert.equal((await fs.stat(claudeSettings, { bigint: true })).ino, claudeStatBefore.ino);
    assert.deepEqual(await fs.readdir(path.join(root, ".claude")), ["settings.json"]);
  }

  // 3. Ancestor directory swap (stage-work -> .aiden) after temp staging, before displacement.
  {
    const originalOpen = fsPromises.open;
    let swapped = false;
    fsPromises.open = (async (...args: Parameters<typeof fsPromises.open>) => {
      const handle = await originalOpen(...args);
      const target = String(args[0]);
      if (!swapped && target.startsWith(path.join(root, "stage-work")) && target.endsWith(".tmp")) {
        const originalClose = handle.close.bind(handle);
        handle.close = async () => {
          await originalClose();
          if (!swapped) {
            swapped = true;
            await fs.rename(path.join(root, "stage-work"), path.join(root, "stage-work-aside"));
            await fs.symlink(path.join(root, ".aiden"), path.join(root, "stage-work"));
          }
        };
      }
      return handle;
    }) as typeof fsPromises.open;
    syncBuiltinESMExports();
    try {
      await assert.rejects(
        () =>
          service.write("device-1", workspace.id, byPath.get("stage-work/hooks.json")!, {
            content: canary,
            expectedVersion: version,
          }),
        (error: unknown) =>
          error instanceof AidenRemoteServiceError &&
          error.code === "capability_denied" &&
          error.status === 403,
      );
      assert.equal(swapped, true);
    } finally {
      fsPromises.open = originalOpen;
      syncBuiltinESMExports();
    }
    assert.equal(await fs.readFile(aidenHooks, "utf8"), shared);
    assert.equal((await fs.stat(aidenHooks, { bigint: true })).ino, hooksStatBefore.ino);
    assert.deepEqual(await fs.readdir(path.join(root, ".aiden")), ["hooks.json"]);
  }

  // 4. Simulated kernel race right at rename: post-displace descriptor identity check refuses link and restores target.
  {
    const originalRename = fsPromises.rename;
    let swapped = false;
    fsPromises.rename = (async (...args: Parameters<typeof fsPromises.rename>) => {
      if (!swapped && String(args[0]) === raceBenign) {
        swapped = true;
        await originalRename(path.join(root, "race-work"), path.join(root, "race-work-aside"));
        await fs.symlink(path.join(root, ".aiden"), path.join(root, "race-work"));
      }
      return originalRename(...args);
    }) as typeof fsPromises.rename;
    syncBuiltinESMExports();
    try {
      await assert.rejects(
        () =>
          service.write("device-1", workspace.id, byPath.get("race-work/hooks.json")!, {
            content: canary,
            expectedVersion: version,
          }),
        (error: unknown) =>
          error instanceof AidenRemoteServiceError &&
          error.code === "filesystem_identity_changed" &&
          error.status === 409,
      );
      assert.equal(swapped, true);
    } finally {
      fsPromises.rename = originalRename;
      syncBuiltinESMExports();
    }
    assert.equal(await fs.readFile(aidenHooks, "utf8"), shared);
    assert.equal((await fs.stat(aidenHooks, { bigint: true })).ino, hooksStatBefore.ino);
    assert.deepEqual(await fs.readdir(path.join(root, ".aiden")), ["hooks.json"]);
  }
});

test("shared remote file helpers preserve display-path scope messages, wire bounds, write validation, and conflict mapping", () => {
  assert.equal(safeDisplayPath("Sources/App.swift", "workspace"), "Sources/App.swift");
  assert.equal(safeDisplayPath("Notes/plan.md", "bot"), "Notes/plan.md");
  for (const invalidPath of [
    "",
    "/abs/file.ts",
    "up/../escape.ts",
    "bad\u0000name.ts",
    "bad\u007fname.ts",
    "a".repeat(MAX_DISPLAY_PATH_LENGTH + 1),
  ]) {
    assert.throws(
      () => safeDisplayPath(invalidPath, "bot"),
      (caught: unknown) =>
        caught instanceof AidenRemoteServiceError &&
        caught.code === "workspace_unavailable" &&
        caught.status === 409 &&
        caught.message === "A Bot file could not be projected safely.",
    );
    assert.throws(
      () => safeDisplayPath(invalidPath, "workspace"),
      (caught: unknown) =>
        caught instanceof AidenRemoteServiceError &&
        caught.code === "workspace_unavailable" &&
        caught.status === 409 &&
        caught.message === "A workspace file could not be projected safely.",
    );
  }

  assert.equal(
    languageFor({ path: "a.SWIFT", name: "a.SWIFT", parentPath: "", depth: 0, kind: "file" }),
    "Swift",
  );
  assert.equal(
    languageFor({ path: "dir.ts", name: "dir.ts", parentPath: "", depth: 0, kind: "directory" }),
    undefined,
  );
  assert.equal(
    languageFor({ path: "x.toString", name: "x.toString", parentPath: "", depth: 0, kind: "file" }),
    undefined,
  );

  const validVersion = "a".repeat(64);
  assert.deepEqual(parseWrite({ content: "ok", expectedVersion: validVersion }), {
    content: "ok",
    expectedVersion: validVersion,
  });
  for (const badBody of [
    null,
    [],
    { content: "ok" },
    { content: "ok", expectedVersion: validVersion, extra: true },
    { content: "x".repeat(1_500_001), expectedVersion: validVersion },
    { content: "ok", expectedVersion: "A".repeat(64) },
  ]) {
    assert.throws(
      () => parseWrite(badBody),
      (caught: unknown) =>
        caught instanceof AidenRemoteServiceError &&
        caught.code === "invalid_request" &&
        caught.status === 400,
    );
  }

  const longName = "n".repeat(300);
  const projected = projectedFileEntry("file_1", "sub/file.ts", {
    path: "sub/file.ts",
    name: `${longName}.ts`,
    parentPath: "sub",
    depth: 1,
    kind: "file",
    size: MAX_WIRE_FILE_SIZE,
  });
  assert.equal(projected.name.length, 255);
  assert.equal(projected.size, MAX_WIRE_FILE_SIZE);
  assert.equal(projected.language, "TypeScript");

  const oversized = projectedFileEntry("file_2", "sub/huge.bin", {
    path: "sub/huge.bin",
    name: "huge.bin",
    parentPath: "sub",
    depth: 1,
    kind: "file",
    size: MAX_WIRE_FILE_SIZE + 1,
  });
  assert.equal("size" in oversized, false);
  assert.equal("language" in oversized, false);

  assert.deepEqual(projectedFileIndex("snap_1", [projected], true), {
    snapshotId: "snap_1",
    entries: [projected],
    truncated: true,
    maxEntries: 4_000,
    maxDepth: 20,
  });

  const doc = projectedDocument("file_1", "sub/file.ts", {
    path: "sub/file.ts",
    content: "hello",
    size: 5,
    modifiedAt: 1,
    version: validVersion,
    warning: "w".repeat(600),
  });
  assert.equal(doc.truncated, false);
  assert.equal(doc.warning?.length, 500);

  assert.throws(
    () => mapSnapshotWriteError(new WorkspaceFileError("changed_on_disk", "stale")),
    (caught: unknown) =>
      caught instanceof AidenRemoteServiceError &&
      caught.code === "revision_conflict" &&
      caught.status === 409 &&
      caught.message === "This file changed on your computer. Reload it before saving.",
  );
  assert.throws(
    () => mapSnapshotWriteError(new WorkspaceFileError("target_denied", "protected")),
    (caught: unknown) =>
      caught instanceof AidenRemoteServiceError &&
      caught.code === "capability_denied" &&
      caught.status === 403,
  );
  assert.throws(
    () => mapSnapshotWriteError(new WorkspaceFileError("identity_changed", "swapped")),
    (caught: unknown) =>
      caught instanceof AidenRemoteServiceError &&
      caught.code === "filesystem_identity_changed" &&
      caught.status === 409,
  );
  assert.throws(
    () => mapSnapshotWriteError(new WorkspaceFileError("io_error", "disk")),
    (caught: unknown) =>
      caught instanceof AidenRemoteServiceError &&
      caught.code === "workspace_unavailable" &&
      caught.status === 409 &&
      caught.message === "Aiden could not safely save this file on your computer.",
  );
});

test("remote Files readByPath opens nested files directly, supports PUT saves, enforces confinement, and handles >8000-entry folders", async () => {
  const temporary = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-remote-files-by-path-"));
  const root = path.join(temporary, "workspace");
  const outside = path.join(temporary, "outside.txt");
  await fs.mkdir(path.join(root, "a", "b", "c", "d", "e", "f"), { recursive: true });
  await fs.mkdir(path.join(root, ".git"), { recursive: true });
  await fs.mkdir(path.join(root, "node_modules", "pkg"), { recursive: true });
  await fs.mkdir(path.join(root, "dist"), { recursive: true });
  await fs.writeFile(
    path.join(root, "a", "b", "c", "d", "e", "f", "fixture-target.ts"),
    "export const ok = true;\n",
    "utf8",
  );
  await fs.writeFile(path.join(root, ".git", "config"), "[core]\n", "utf8");
  await fs.writeFile(path.join(root, "node_modules", "pkg", "index.js"), "module.exports = 1;\n");
  await fs.writeFile(path.join(root, "dist", "bundle.js"), "console.log(1);\n");
  await fs.writeFile(path.join(root, "binary.bin"), Buffer.from([0x00, 0x01, 0x02, 0xff]));
  await fs.writeFile(path.join(root, "oversized.txt"), "x".repeat(1_500_001), "utf8");
  await fs.writeFile(outside, "secret\n", "utf8");
  await fs.symlink(outside, path.join(root, "escape-link.txt"));
  await fs.symlink(path.join(root, ".git", "config"), path.join(root, "git-link.txt"));

  const workspace: Workspace = {
    id: "workspace-by-path",
    name: "Project",
    folderPath: root,
    permission: "ask",
    createdAt: 1,
    updatedAt: 2,
  };
  const workspaces = new Map([[workspace.id, workspace]]);
  const application = createWorkspaceEnvironmentApplicationService({
    configStore: { getWorkspace: async (id) => workspaces.get(id) },
    workspaceMutationGate: new WorkspaceMutationGate(),
    workspaceOperationRegistry: new WorkspaceOperationRegistry(),
    assertManagedWorktreeAdmission: async () => undefined,
    realpath: fs.realpath,
    stat: fs.stat,
  });
  const handles = new AidenOpaqueHandleStore();
  const owners = new AidenRemoteWorkspaceOwnerRegistry();
  const service = new AidenRemoteFileService({
    instanceId: "instance-1",
    application,
    owners,
    handles,
  });

  try {
    // Direct read of deeply nested file returns live opaque handle and content.
    const doc = await service.readByPath("device-1", workspace.id, "a/b/c/d/e/f/fixture-target.ts");
    assert.match(doc.id, /^file_[A-Za-z0-9_-]{43}$/u);
    assert.equal(doc.displayPath, "a/b/c/d/e/f/fixture-target.ts");
    assert.equal(doc.content, "export const ok = true;\n");
    assert.equal(
      doc.version,
      createHash("sha256").update("export const ok = true;\n").digest("hex"),
    );
    assert.equal(doc.truncated, false);

    // The issued handle is usable for subsequent reads and writes (PUT compatibility).
    const reread = await service.read("device-1", workspace.id, doc.id);
    assert.equal(reread.content, doc.content);
    const saved = await service.write("device-1", workspace.id, doc.id, {
      content: "export const ok = false;\n",
      expectedVersion: doc.version,
    });
    assert.equal(saved.displayPath, "a/b/c/d/e/f/fixture-target.ts");
    assert.equal(saved.content, "export const ok = false;\n");
    const targetFilePath = path.join(root, "a", "b", "c", "d", "e", "f", "fixture-target.ts");
    assert.equal(await fs.readFile(targetFilePath, "utf8"), "export const ok = false;\n");

    // Invalid, excluded, traversal, escaping, non-regular, binary, missing, and oversized paths fail closed with 409.
    const deep21 = `${Array.from({ length: 20 }, (_, i) => `d${i}`).join("/")}/file.ts`;
    const rejectedPaths = [
      "../outside.txt",
      "a/../outside.txt",
      "./a/b/c/d/e/f/target.ts",
      "a/./b/c/d/e/f/target.ts",
      "/etc/passwd",
      "a\\b\\target.ts",
      "a//b/target.ts",
      deep21,
      ".git/config",
      ".GIT/config",
      "node_modules/pkg/index.js",
      "dist/bundle.js",
      "escape-link.txt",
      "git-link.txt",
      "a/b",
      "does-not-exist.ts",
      "binary.bin",
      "oversized.txt",
    ];
    for (const badPath of rejectedPaths) {
      await assert.rejects(
        () => service.readByPath("device-1", workspace.id, badPath),
        (error: unknown) =>
          error instanceof AidenRemoteServiceError &&
          error.status === 409 &&
          error.code === "workspace_unavailable",
        `Expected 409 workspace_unavailable for ${badPath}`,
      );
    }

    // Large directory with >8,000 entries still opens cleanly in one call.
    const bigDir = path.join(root, "big");
    await fs.mkdir(bigDir, { recursive: true });
    const batchSize = 200;
    for (let start = 0; start < 8_100; start += batchSize) {
      await Promise.all(
        Array.from({ length: batchSize }, (_, offset) =>
          fs.writeFile(path.join(bigDir, `f_${String(start + offset).padStart(5, "0")}.txt`), ""),
        ),
      );
    }
    await fs.writeFile(path.join(bigDir, "zzz_target.txt"), "found in >8000 entries\n", "utf8");
    const bigDoc = await service.readByPath("device-1", workspace.id, "big/zzz_target.txt");
    assert.equal(bigDoc.displayPath, "big/zzz_target.txt");
    assert.equal(bigDoc.content, "found in >8000 entries\n");
    assert.match(bigDoc.id, /^file_[A-Za-z0-9_-]{43}$/u);
  } finally {
    await fs.rm(temporary, { recursive: true, force: true });
  }
});
