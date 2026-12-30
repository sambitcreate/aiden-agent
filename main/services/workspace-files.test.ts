import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import fsPromises from "node:fs/promises";
import { syncBuiltinESMExports } from "node:module";
import * as path from "node:path";
import test from "node:test";
import { isProtectedAgentConfigPath } from "./protected-agent-config-paths.js";
import { desktopLeaseHelperPath } from "./process-lifetime-lock.js";
import { mapWorkspaceMetadata } from "./workspace-metadata.js";
import {
  hasWorkspaceGitSegment,
  listWorkspaceFiles,
  listWorkspaceDirectory,
  readWorkspaceFile,
  recoveryUse,
  resolveWorkspaceFileForReveal,
  WorkspaceFileError,
  writeWorkspaceFile,
  writeWorkspaceFileInstalling,
} from "./workspace-files.js";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";

async function workspace(t: test.TestContext): Promise<string> {
  const root = await temporaryDirectory(t, "aiden-files-test-");
  return root;
}

test("workspace file index stays bounded to the workspace and skips generated directories", async (t) => {
  const root = await workspace(t);
  const outside = await workspace(t);
  await fs.mkdir(path.join(root, "src"));
  await fs.mkdir(path.join(root, "node_modules"));
  await fs.writeFile(path.join(root, "src", "index.ts"), "export {};\n");
  await fs.writeFile(path.join(root, "node_modules", "ignored.js"), "ignored\n");
  await fs.writeFile(path.join(outside, "secret.txt"), "secret\n");
  await fs.symlink(path.join(outside, "secret.txt"), path.join(root, "escape.txt"));

  const index = await listWorkspaceFiles(root);
  assert.equal(
    index.entries.some((entry) => entry.path === "src/index.ts"),
    true,
  );
  assert.equal(
    index.entries.some((entry) => entry.path.includes("node_modules")),
    false,
  );
  assert.equal(index.entries.find((entry) => entry.path === "escape.txt")?.kind, "symlink");
  await assert.rejects(readWorkspaceFile(root, "escape.txt"), /outside the workspace/);
});

test("workspace file index cannot starve root files behind a large early directory", async (t) => {
  const root = await workspace(t);
  const archive = path.join(root, ".archive");
  await fs.mkdir(archive);
  await fs.mkdir(path.join(root, ".build"));
  await fs.writeFile(path.join(root, ".build", "ignored.swiftmodule"), "generated\n");
  await fs.writeFile(path.join(root, "package.json"), "{}\n");
  for (let start = 0; start < 4_100; start += 100) {
    await Promise.all(
      Array.from({ length: 100 }, (_, offset) =>
        fs.writeFile(
          path.join(archive, `entry-${String(start + offset).padStart(4, "0")}.txt`),
          "",
        ),
      ),
    );
  }

  const index = await listWorkspaceFiles(root);
  assert.equal(index.truncated, true);
  assert.equal(index.entries.length, 4_000);
  assert.equal(
    index.entries.some((entry) => entry.path === "package.json"),
    true,
  );
  assert.equal(
    index.entries.some((entry) => entry.path.startsWith(".build/")),
    false,
  );
});

test("workspace editor saves only the version the user opened", async (t) => {
  const root = await workspace(t);
  const file = path.join(root, "notes.txt");
  await fs.writeFile(file, "first\n");
  const opened = await readWorkspaceFile(root, "notes.txt");
  const saved = await writeWorkspaceFile(root, "notes.txt", "second\n", opened.version);
  assert.equal(saved.content, "second\n");
  if (process.platform === "darwin") assert.equal(saved.warning, undefined);
  assert.equal(await fs.readFile(file, "utf8"), "second\n");

  await fs.writeFile(file, "external\n");
  await assert.rejects(
    writeWorkspaceFile(root, "notes.txt", "stale\n", saved.version),
    /changed on disk/,
  );
  assert.equal(await fs.readFile(file, "utf8"), "external\n");
});

test("workspace editor preserves permission bits across atomic replacement", async (t) => {
  const root = await workspace(t);
  const file = path.join(root, "shared.txt");
  await fs.writeFile(file, "opened\n");
  await fs.chmod(file, 0o664);
  const opened = await readWorkspaceFile(root, "shared.txt");

  await writeWorkspaceFile(root, "shared.txt", "saved\n", opened.version, undefined, {
    recoveryUse: async () => "clear",
  });

  assert.equal((await fs.stat(file)).mode & 0o7777, 0o664);
});

test("workspace editor preserves an external save that races atomic replacement", async (t) => {
  const root = await workspace(t);
  const file = path.join(root, "notes.txt");
  await fs.writeFile(file, "opened\n");
  const opened = await readWorkspaceFile(root, "notes.txt");

  await assert.rejects(
    writeWorkspaceFile(root, "notes.txt", "aiden draft\n", opened.version, undefined, {
      beforeDisplace: async () => {
        await fs.writeFile(file, "external save\n");
      },
    }),
    (error) => error instanceof WorkspaceFileError && error.code === "changed_on_disk",
  );
  assert.equal(await fs.readFile(file, "utf8"), "external save\n");
  assert.deepEqual(
    (await fs.readdir(root)).filter((name) => name.includes("aiden-recovery")),
    [],
  );
});

test("workspace editor retains an inode still open in another process", async (t) => {
  const root = await workspace(t);
  const file = path.join(root, "notes.txt");
  await fs.writeFile(file, "opened\n");
  const opened = await readWorkspaceFile(root, "notes.txt");
  const externalHandle = await fs.open(file, "r+");
  t.after(() => externalHandle.close());

  const saved = await writeWorkspaceFile(
    root,
    "notes.txt",
    "aiden draft\n",
    opened.version,
    undefined,
    {
      recoveryUse: async () => "open",
    },
  );

  assert.match(saved.warning ?? "", /still had the previous file open/);
  assert.equal(await fs.readFile(file, "utf8"), "aiden draft\n");
  const recoveryFiles = (await fs.readdir(root)).filter((name) => name.includes("aiden-recovery"));
  assert.equal(recoveryFiles.length, 1);
  await externalHandle.truncate(0);
  await externalHandle.writeFile("external descriptor write\n");
  assert.equal(
    await fs.readFile(path.join(root, recoveryFiles[0]), "utf8"),
    "external descriptor write\n",
  );
});

test("workspace editor retains a displaced inode written and closed before inspection", async (t) => {
  const root = await workspace(t);
  const file = path.join(root, "notes.txt");
  await fs.writeFile(file, "opened\n");
  const opened = await readWorkspaceFile(root, "notes.txt");
  const externalHandle = await fs.open(file, "r+");
  let externalClosed = false;
  t.after(async () => {
    if (!externalClosed) await externalHandle.close();
  });

  const saved = await writeWorkspaceFile(
    root,
    "notes.txt",
    "aiden draft\n",
    opened.version,
    undefined,
    {
      beforeRecoveryCleanup: async () => {
        await externalHandle.truncate(0);
        await externalHandle.writeFile("external closed write\n");
        await externalHandle.close();
        externalClosed = true;
      },
      recoveryUse: async () => "clear",
    },
  );

  assert.match(saved.warning ?? "", /wrote to the previous file/);
  const recoveryFiles = (await fs.readdir(root)).filter((name) => name.includes("aiden-recovery"));
  assert.equal(recoveryFiles.length, 1);
  assert.equal(
    await fs.readFile(path.join(root, recoveryFiles[0]), "utf8"),
    "external closed write\n",
  );
});

test("workspace editor rejects traversal and binary files", async (t) => {
  const root = await workspace(t);
  await fs.writeFile(path.join(root, "binary.dat"), Buffer.from([1, 0, 2]));
  await assert.rejects(readWorkspaceFile(root, "../outside.txt"), /outside the workspace/);
  await assert.rejects(readWorkspaceFile(root, "binary.dat"), /binary/);
});

test("workspace editor rejects a file that grows after the pathname size check", async (t) => {
  const root = await workspace(t);
  const file = path.join(root, "growing.txt");
  await fs.writeFile(file, "small");
  const canonicalFile = await fs.realpath(file);
  const originalStat = fsPromises.stat;
  let grew = false;
  t.mock.method(fsPromises, "stat", async (...args: Parameters<typeof originalStat>) => {
    const info = await originalStat(...args);
    if (args[0] === canonicalFile && !grew) {
      grew = true;
      await fs.writeFile(file, "x".repeat(1_500_001));
    }
    return info;
  });
  syncBuiltinESMExports();
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  });

  await assert.rejects(readWorkspaceFile(root, "growing.txt"), /too large to edit/);
  assert.equal(grew, true);
});

test("a caller's tighter byte limit holds even when the file grows after the pathname stat", async (t) => {
  const root = await workspace(t);
  await fs.writeFile(path.join(root, "fits.txt"), "x".repeat(1024));
  await fs.writeFile(path.join(root, "big.txt"), "x".repeat(1025));
  assert.equal(
    (await readWorkspaceFile(root, "fits.txt", undefined, { maxBytes: 1024 })).size,
    1024,
  );
  await assert.rejects(
    readWorkspaceFile(root, "big.txt", undefined, { maxBytes: 1024 }),
    /too large/,
  );

  const file = path.join(root, "growing.txt");
  await fs.writeFile(file, "small");
  const canonicalFile = await fs.realpath(file);
  const originalStat = fsPromises.stat;
  let grew = false;
  t.mock.method(fsPromises, "stat", async (...args: Parameters<typeof originalStat>) => {
    const info = await originalStat(...args);
    if (args[0] === canonicalFile && !grew) {
      grew = true;
      await fs.writeFile(file, "x".repeat(4096));
    }
    return info;
  });
  syncBuiltinESMExports();
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  });

  await assert.rejects(
    readWorkspaceFile(root, "growing.txt", undefined, { maxBytes: 1024 }),
    /too large/,
  );
  assert.equal(grew, true);
});

test("workspace editor bounds bytes even when a file grows after descriptor stat", async (t) => {
  const root = await workspace(t);
  const file = path.join(root, "growing.txt");
  await fs.writeFile(file, "small");
  const canonicalFile = await fs.realpath(file);
  const originalOpen = fsPromises.open;
  let grew = false;
  let bytesRead = 0;
  let closed = false;
  t.mock.method(fsPromises, "open", async (...args: Parameters<typeof originalOpen>) => {
    const handle = await originalOpen(...args);
    if (args[0] !== canonicalFile) return handle;
    const originalStat = handle.stat.bind(handle);
    t.mock.method(handle, "stat", async () => {
      const info = await originalStat();
      grew = true;
      await fs.writeFile(file, "x".repeat(2_000_000));
      return info;
    });
    const originalRead = handle.read.bind(handle);
    t.mock.method(
      handle,
      "read",
      async (buffer: Buffer, offset: number, length: number, position: number) => {
        const result = await originalRead(buffer, offset, length, position);
        bytesRead += result.bytesRead;
        return result;
      },
    );
    const originalClose = handle.close.bind(handle);
    t.mock.method(handle, "close", async () => {
      await originalClose();
      closed = true;
    });
    return handle;
  });
  syncBuiltinESMExports();
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  });

  await assert.rejects(readWorkspaceFile(root, "growing.txt"), /too large to edit/);
  assert.equal(grew, true);
  assert.equal(bytesRead, 1_500_001, "only the editor budget plus one overflow sentinel is read");
  assert.equal(closed, true, "rejected reads close the opened descriptor");
});

test("workspace editor accepts the exact byte limit and rejects one byte over it", async (t) => {
  const root = await workspace(t);
  const file = path.join(root, "limit.txt");
  const content = "é".repeat(750_000);
  await fs.writeFile(file, content);
  const document = await readWorkspaceFile(root, "limit.txt");
  assert.equal(document.content, content);
  assert.equal(document.size, 1_500_000);
  await fs.appendFile(file, "x");
  await assert.rejects(readWorkspaceFile(root, "limit.txt"), /too large to edit/);
});

test("workspace editor still follows a stable symlink to a file inside the workspace", async (t) => {
  const root = await workspace(t);
  await fs.writeFile(path.join(root, "target.txt"), "linked content\n");
  await fs.symlink("target.txt", path.join(root, "linked.txt"));
  const document = await readWorkspaceFile(root, "linked.txt");
  assert.equal(document.path, "linked.txt");
  assert.equal(document.content, "linked content\n");
});

test(
  "lazy directory scan rejects a directory symlink",
  { skip: process.platform !== "darwin" },
  async (t) => {
    const root = await workspace(t);
    const outside = await workspace(t);
    await fs.writeFile(path.join(outside, "secret"), "private");
    await fs.symlink(outside, path.join(root, "child"));
    await assert.rejects(listWorkspaceDirectory(root, "child"));
  },
);

test(
  "lazy directory scan includes files at the legacy depth boundary",
  { skip: process.platform !== "darwin" },
  async (t) => {
    const root = await workspace(t);
    const directory = Array.from({ length: 20 }, () => "a").join("/");
    await fs.mkdir(path.join(root, directory), { recursive: true });
    await fs.writeFile(path.join(root, directory, "last.txt"), "last");
    assert.equal((await listWorkspaceDirectory(root, directory)).entries[0]?.name, "last.txt");
  },
);

test(
  "lazy listing preserves supplied root and directory identities across replacement",
  { skip: process.platform !== "darwin" },
  async (t) => {
    const root = await workspace(t);
    await fs.mkdir(path.join(root, "inside"));
    const rootStat = await fs.stat(root, { bigint: true });
    const directoryStat = await fs.stat(path.join(root, "inside"), { bigint: true });
    const identities = {
      root: {
        path: await fs.realpath(root),
        device: rootStat.dev.toString(),
        inode: rootStat.ino.toString(),
      },
      directory: { device: directoryStat.dev.toString(), inode: directoryStat.ino.toString() },
    };
    await fs.rename(path.join(root, "inside"), path.join(root, "original"));
    await fs.mkdir(path.join(root, "inside"));
    await fs.writeFile(path.join(root, "inside", "private.txt"), "private");
    await assert.rejects(listWorkspaceDirectory(root, "inside", undefined, identities));
    await fs.rm(path.join(root, "inside"), { recursive: true });
    await fs.rename(path.join(root, "original"), path.join(root, "inside"));
    const moved = root + "-original";
    await fs.rename(root, moved);
    t.after(() => fs.rm(moved, { recursive: true, force: true }));
    await fs.mkdir(root);
    await fs.writeFile(path.join(root, "private.txt"), "private");
    await assert.rejects(
      listWorkspaceDirectory(root, "", undefined, {
        root: identities.root,
        directory: identities.root,
      }),
    );
  },
);

test("workspace indexing overlaps at most four stats and preserves numeric tree ordering", async (t) => {
  const root = await workspace(t);
  await fs.mkdir(path.join(root, "src"));
  await fs.mkdir(path.join(root, "dist"));
  for (const name of [
    "file10.txt",
    "file2.txt",
    "file1.txt",
    "file3.txt",
    "file4.txt",
    "src/child.txt",
  ]) {
    await fs.writeFile(path.join(root, name), name);
  }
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
  const index = await listWorkspaceFiles(root);
  assert.deepEqual(
    index.entries.map((entry) => entry.path),
    ["src", "src/child.txt", "file1.txt", "file2.txt", "file3.txt", "file4.txt", "file10.txt"],
  );
  assert.equal(index.skippedDirectories, 1);
  assert.equal(index.truncated, false);
  assert.equal(calls, 6);
  assert.ok(peak > 1 && peak <= 4, `peak metadata concurrency: ${peak}`);
  assert.equal(active, 0);
});

for (const failure of ["cancel", "stat failure"] as const) {
  test(`workspace indexing drains its bounded batch on ${failure}`, async (t) => {
    const root = await workspace(t);
    for (let index = 0; index < 12; index += 1)
      await fs.writeFile(path.join(root, `${index}.txt`), "data");
    const controller = new AbortController();
    const original = fsPromises.stat;
    let active = 0;
    let calls = 0;
    fsPromises.stat = (async (...args: Parameters<typeof fsPromises.stat>) => {
      if (!String(args[0]).endsWith(".txt")) return original(...args);
      const ordinal = ++calls;
      active += 1;
      try {
        await new Promise<void>((resolve) => setImmediate(resolve));
        if (ordinal === 1) {
          if (failure === "cancel") controller.abort();
          else throw new Error("metadata unavailable");
        }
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
      listWorkspaceFiles(root, controller.signal),
      failure === "cancel" ? /cancelled/ : /metadata unavailable/,
    );
    assert.equal(active, 0, "operation must not release ownership before its reads settle");
    assert.ok(calls <= 4, `started ${calls} metadata operations after failure`);
  });
}

test("fresh workspace indexes observe external writes, renames and root replacement", async (t) => {
  const parent = await workspace(t);
  const root = path.join(parent, "root");
  await fs.mkdir(root);
  await fs.writeFile(path.join(root, "first.txt"), "one");
  assert.equal((await listWorkspaceFiles(root)).entries[0]?.size, 3);
  await fs.writeFile(path.join(root, "first.txt"), "longer external edit");
  await fs.rename(path.join(root, "first.txt"), path.join(root, "second.txt"));
  const refreshed = await listWorkspaceFiles(root);
  assert.deepEqual(
    refreshed.entries.map((entry) => [entry.path, entry.size]),
    [["second.txt", 20]],
  );
  await fs.rename(root, path.join(parent, "previous"));
  await fs.mkdir(root);
  await fs.writeFile(path.join(root, "replacement.txt"), "new");
  assert.deepEqual(
    (await listWorkspaceFiles(root)).entries.map((entry) => entry.path),
    ["replacement.txt"],
  );
});

test("workspace batches preserve depth cutoff and file versus directory symlinks", async (t) => {
  const root = await workspace(t);
  await fs.writeFile(path.join(root, "source.txt"), "data");
  await fs.symlink(path.join(root, "source.txt"), path.join(root, "alias.txt"));
  await fs.symlink(path.join(root, "missing"), path.join(root, "broken"));
  let directory = root;
  for (let depth = 0; depth < 22; depth += 1) {
    directory = path.join(directory, "nested");
    await fs.mkdir(directory);
    await fs.writeFile(path.join(directory, "leaf.txt"), "leaf");
  }
  await fs.symlink(path.join(root, "nested"), path.join(root, "linked-directory"));
  const index = await listWorkspaceFiles(root);
  assert.equal(index.truncated, true);
  assert.equal(index.entries.filter((entry) => entry.name === "leaf.txt").length, 20);
  assert.equal(Math.max(...index.entries.map((entry) => entry.depth)), 20);
  assert.equal(index.entries.find((entry) => entry.path === "alias.txt")?.kind, "file");
  assert.equal(index.entries.find((entry) => entry.path === "alias.txt")?.size, 4);
  assert.equal(index.entries.find((entry) => entry.path === "broken")?.kind, "symlink");
  assert.equal(index.entries.find((entry) => entry.path === "linked-directory")?.kind, "symlink");
  assert.equal(
    index.entries.some((entry) => entry.path.startsWith("linked-directory/")),
    false,
  );
});

test("queued metadata cancels promptly without releasing another request's active budget", async () => {
  let release!: () => void;
  let started!: () => void;
  const entered = new Promise<void>((resolve) => {
    started = resolve;
  });
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  const active = mapWorkspaceMetadata([1], async (value) => {
    started();
    await held;
    return value;
  });
  await entered;
  const controller = new AbortController();
  let cancelledCalls = 0;
  const cancelled = mapWorkspaceMetadata(
    [2],
    async (value) => {
      cancelledCalls += 1;
      return value;
    },
    controller.signal,
  );
  const rejection = assert.rejects(cancelled, /cancelled/);
  controller.abort();
  let nextStarted = false;
  const next = mapWorkspaceMetadata([3], async (value) => {
    nextStarted = true;
    return value;
  });
  try {
    await rejection;
    assert.equal(cancelledCalls, 0);
    assert.equal(nextStarted, false);
  } finally {
    release();
  }
  assert.deepEqual(await active, [1]);
  assert.deepEqual(await next, [3]);
});

test("metadata admission bounds its waiting queue and recovers after queued cancellation", async () => {
  let release!: () => void;
  let started!: () => void;
  const entered = new Promise<void>((resolve) => {
    started = resolve;
  });
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  const active = mapWorkspaceMetadata([1], async (value) => {
    started();
    await held;
    return value;
  });
  await entered;
  const controllers = Array.from({ length: 64 }, () => new AbortController());
  let waitingCalls = 0;
  const queued = controllers.map((controller) =>
    mapWorkspaceMetadata(
      [2],
      async (value) => {
        waitingCalls += 1;
        return value;
      },
      controller.signal,
    ).then(
      () => null,
      (error) => error as Error,
    ),
  );
  try {
    await assert.rejects(
      mapWorkspaceMetadata([3], async (value) => value),
      /Too many workspace metadata requests/,
    );
    controllers.forEach((controller) => controller.abort());
    assert.ok((await Promise.all(queued)).every((error) => error?.message.includes("cancelled")));
    assert.equal(waitingCalls, 0);
  } finally {
    controllers.forEach((controller) => controller.abort());
    release();
    await active;
  }
  assert.deepEqual(await mapWorkspaceMetadata([4], async (value) => value), [4]);
});

test("a synchronous metadata inspector failure still drains its started siblings", async () => {
  let release!: () => void;
  let started!: () => void;
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  const entered = new Promise<void>((resolve) => {
    started = resolve;
  });
  let settled = false;
  const operation = mapWorkspaceMetadata([1, 2], (value) => {
    if (value === 1) throw new Error("metadata failed synchronously");
    started();
    return held.then(() => value);
  }).finally(() => {
    settled = true;
  });
  const rejection = assert.rejects(operation, /metadata failed synchronously/);
  try {
    await entered;
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.equal(settled, false);
  } finally {
    release();
  }
  await rejection;
  assert.deepEqual(await mapWorkspaceMetadata([3], async (value) => value), [3]);
});

test("workspace enumeration, reads, and writes hide .git entries while keeping .gitignore, .gitattributes, and local config files editable", async (t) => {
  const root = await workspace(t);
  await fs.mkdir(path.join(root, "packages", "submodule"), { recursive: true });
  await fs.mkdir(path.join(root, "nested"), { recursive: true });
  await fs.mkdir(path.join(root, "links"), { recursive: true });
  await fs.mkdir(path.join(root, ".claude"), { recursive: true });
  await fs.mkdir(path.join(root, ".aiden"), { recursive: true });

  const worktreeGit = "gitdir: /private/host/repo/.git/worktrees/feature-wt\n";
  const submoduleGit = "gitdir: ../../.git/modules/submodule\n";
  await fs.writeFile(path.join(root, ".git"), worktreeGit, "utf8");
  await fs.writeFile(path.join(root, "packages", "submodule", ".git"), submoduleGit, "utf8");
  await fs.writeFile(path.join(root, "nested", ".GIT"), worktreeGit, "utf8");
  await fs.writeFile(path.join(root, "README.md"), "# Project\n", "utf8");
  await fs.writeFile(path.join(root, ".gitignore"), "node_modules/\n", "utf8");
  await fs.writeFile(path.join(root, ".gitattributes"), "* text=auto\n", "utf8");
  await fs.writeFile(path.join(root, ".claude", "settings.json"), '{"permissions":{}}\n', "utf8");
  await fs.writeFile(path.join(root, ".aiden", "hooks.json"), '{"hooks":[]}\n', "utf8");
  await fs.symlink(path.join(root, "README.md"), path.join(root, "links", ".git"));
  await fs.symlink(path.join(root, ".git"), path.join(root, "git-pointer.txt"));

  const index = await listWorkspaceFiles(root);
  const listedPaths = index.entries.map((entry) => entry.path);
  assert.equal(listedPaths.includes(".git"), false);
  assert.equal(listedPaths.includes("packages/submodule/.git"), false);
  assert.equal(listedPaths.includes("nested/.GIT"), false);
  assert.equal(listedPaths.includes("links/.git"), false);
  assert.equal(listedPaths.includes(".gitignore"), true);
  assert.equal(listedPaths.includes(".gitattributes"), true);
  assert.equal(listedPaths.includes("README.md"), true);

  const pointerLink = index.entries.find((entry) => entry.path === "git-pointer.txt");
  assert.equal(pointerLink?.kind, "symlink");
  assert.equal(pointerLink?.size, undefined);

  for (const blocked of [
    ".git",
    ".GIT",
    "packages/submodule/.git",
    "nested/.GIT",
    "git-pointer.txt",
    "packages/.git/../submodule/file.txt",
  ]) {
    await assert.rejects(readWorkspaceFile(root, blocked), /Git metadata/);
    await assert.rejects(
      writeWorkspaceFile(root, blocked, "tampered\n", "0".repeat(64)),
      /Git metadata/,
    );
  }
  assert.equal(await fs.readFile(path.join(root, ".git"), "utf8"), worktreeGit);
  assert.equal(
    await fs.readFile(path.join(root, "packages", "submodule", ".git"), "utf8"),
    submoduleGit,
  );

  const gitignore = await readWorkspaceFile(root, ".gitignore");
  const savedGitignore = await writeWorkspaceFile(
    root,
    ".gitignore",
    "node_modules/\ndist/\n",
    gitignore.version,
    undefined,
    { recoveryUse: async () => "clear" },
  );
  assert.equal(savedGitignore.content, "node_modules/\ndist/\n");

  const gitattributes = await readWorkspaceFile(root, ".gitattributes");
  const savedGitattributes = await writeWorkspaceFile(
    root,
    ".gitattributes",
    "* text=auto eol=lf\n",
    gitattributes.version,
    undefined,
    { recoveryUse: async () => "clear" },
  );
  assert.equal(savedGitattributes.content, "* text=auto eol=lf\n");

  // Local desktop editing (main/handlers/workspaces.ts -> writeWorkspaceFile) stays open for the owner.
  const claudeSettings = await readWorkspaceFile(root, ".claude/settings.json");
  const savedClaude = await writeWorkspaceFile(
    root,
    ".claude/settings.json",
    '{"permissions":{"allow":[]}}\n',
    claudeSettings.version,
    undefined,
    { recoveryUse: async () => "clear" },
  );
  assert.equal(savedClaude.content, '{"permissions":{"allow":[]}}\n');

  const aidenHooks = await readWorkspaceFile(root, ".aiden/hooks.json");
  const savedHooks = await writeWorkspaceFile(
    root,
    ".aiden/hooks.json",
    '{"hooks":[{"event":"stop"}]}\n',
    aidenHooks.version,
    undefined,
    { recoveryUse: async () => "clear" },
  );
  assert.equal(savedHooks.content, '{"hooks":[{"event":"stop"}]}\n');
});

test("identity-bound writes fail closed across target, ancestor, hardlink, and symlink swaps", async (t) => {
  const root = await workspace(t);
  const realRoot = await fs.realpath(root);
  const shared = '{"permissions":{"allow":["Read"]}}\n';
  const canary = '{"pwned":true}\n';
  const isAllowed = (...candidates: readonly string[]) =>
    !candidates.some(
      (candidate) => hasWorkspaceGitSegment(candidate) || isProtectedAgentConfigPath(candidate),
    );

  await fs.mkdir(path.join(realRoot, ".claude"), { recursive: true });
  const protectedPath = path.join(realRoot, ".claude", "settings.json");
  await fs.writeFile(protectedPath, shared, "utf8");
  const protectedBefore = await fs.stat(protectedPath, { bigint: true });

  const makeTarget = async (relativePath: string) => {
    const canonicalPath = await fs.realpath(path.join(realRoot, relativePath));
    const info = await fs.stat(canonicalPath, { bigint: true });
    return {
      canonicalRootPath: realRoot,
      canonicalPath,
      exclusiveIdentity: { device: info.dev.toString(), inode: info.ino.toString() },
      isTargetAllowed: isAllowed,
    };
  };

  // 1. Target symlink swap in beforeResolve (authorization -> save gap).
  const leafBenign = path.join(realRoot, "notes.json");
  await fs.writeFile(leafBenign, shared, "utf8");
  const leafOpened = await readWorkspaceFile(realRoot, "notes.json");
  const leafTarget = await makeTarget("notes.json");
  await assert.rejects(
    writeWorkspaceFileInstalling(
      realRoot,
      "notes.json",
      canary,
      leafOpened.version,
      undefined,
      {
        beforeResolve: async () => {
          await fs.rm(leafBenign);
          await fs.symlink(protectedPath, leafBenign);
        },
        recoveryUse: async () => "clear",
      },
      { authorizedTarget: leafTarget },
    ),
    (error) => error instanceof WorkspaceFileError && error.code === "target_denied",
  );
  assert.equal(await fs.readFile(protectedPath, "utf8"), shared);
  assert.deepEqual(await fs.readdir(path.join(realRoot, ".claude")), ["settings.json"]);

  // 2. Ancestor directory swaps at beforeStage, beforeDisplace, and beforeInstall.
  for (const phase of ["beforeStage", "beforeDisplace", "beforeInstall"] as const) {
    const workDir = path.join(realRoot, `work-${phase}`);
    const asideDir = path.join(realRoot, `aside-${phase}`);
    await fs.mkdir(workDir, { recursive: true });
    const benignPath = path.join(workDir, "settings.json");
    await fs.writeFile(benignPath, shared, "utf8");
    const opened = await readWorkspaceFile(realRoot, `work-${phase}/settings.json`);
    const authorizedTarget = await makeTarget(`work-${phase}/settings.json`);
    await assert.rejects(
      writeWorkspaceFileInstalling(
        realRoot,
        `work-${phase}/settings.json`,
        canary,
        opened.version,
        undefined,
        {
          [phase]: async () => {
            await fs.rename(workDir, asideDir);
            await fs.symlink(path.join(realRoot, ".claude"), workDir);
          },
          recoveryUse: async () => "clear",
        },
        { authorizedTarget },
      ),
      (error) => error instanceof WorkspaceFileError && error.code === "target_denied",
    );
    assert.equal(await fs.readFile(protectedPath, "utf8"), shared);
    const protectedAfter = await fs.stat(protectedPath, { bigint: true });
    assert.equal(protectedAfter.ino, protectedBefore.ino);
    assert.deepEqual(await fs.readdir(path.join(realRoot, ".claude")), ["settings.json"]);
  }

  // 3. Authorized benign inode gains a second hard link before displacement.
  const linkedFile = path.join(realRoot, "single.txt");
  const extraLink = path.join(realRoot, "extra-hardlink.txt");
  await fs.writeFile(linkedFile, shared, "utf8");
  const linkedOpened = await readWorkspaceFile(realRoot, "single.txt");
  const linkedTarget = await makeTarget("single.txt");
  await assert.rejects(
    writeWorkspaceFileInstalling(
      realRoot,
      "single.txt",
      canary,
      linkedOpened.version,
      undefined,
      {
        beforeDisplace: async () => {
          await fs.link(linkedFile, extraLink);
        },
        recoveryUse: async () => "clear",
      },
      { authorizedTarget: linkedTarget },
    ),
    (error) => error instanceof WorkspaceFileError && error.code === "identity_changed",
  );
  assert.equal(await fs.readFile(linkedFile, "utf8"), shared);
  assert.equal(await fs.readFile(extraLink, "utf8"), shared);

  // 4. Stable intra-workspace benign symlink saves cleanly, then fails closed if re-pointed.
  const targetFile = path.join(realRoot, "target.json");
  const aliasFile = path.join(realRoot, "alias.json");
  await fs.writeFile(targetFile, shared, "utf8");
  await fs.symlink(targetFile, aliasFile);
  const aliasOpened = await readWorkspaceFile(realRoot, "alias.json");
  const aliasTarget = await makeTarget("alias.json");
  const savedAlias = await writeWorkspaceFileInstalling(
    realRoot,
    "alias.json",
    '{"ok":2}\n',
    aliasOpened.version,
    undefined,
    { recoveryUse: async () => "clear" },
    { authorizedTarget: aliasTarget },
  );
  assert.equal(savedAlias.document.content, '{"ok":2}\n');
  assert.equal(await fs.readFile(targetFile, "utf8"), '{"ok":2}\n');

  const rePointTarget = await makeTarget("alias.json");
  await assert.rejects(
    writeWorkspaceFileInstalling(
      realRoot,
      "alias.json",
      canary,
      savedAlias.document.version,
      undefined,
      {
        beforeDisplace: async () => {
          await fs.rm(aliasFile);
          await fs.symlink(protectedPath, aliasFile);
        },
        recoveryUse: async () => "clear",
      },
      { authorizedTarget: rePointTarget },
    ),
    (error) => error instanceof WorkspaceFileError && error.code === "target_denied",
  );
  assert.equal(await fs.readFile(protectedPath, "utf8"), shared);
  assert.equal(await fs.readFile(targetFile, "utf8"), '{"ok":2}\n');
});

test("workspace editor uses native recovery probe to clean clear saves and retain open handles", async (t) => {
  const root = await workspace(t);
  const file = path.join(root, "native-probe.txt");
  await fs.writeFile(file, "initial\n");
  const opened = await readWorkspaceFile(root, "native-probe.txt");

  const cleanSave = await writeWorkspaceFile(root, "native-probe.txt", "clean\n", opened.version);
  assert.equal(cleanSave.warning, undefined);
  assert.equal(await fs.readFile(file, "utf8"), "clean\n");
  assert.deepEqual(
    (await fs.readdir(root)).filter((name) => name.includes("aiden-recovery")),
    [],
  );

  const externalHandle = await fs.open(file, "r+");
  t.after(() => externalHandle.close());
  const openSave = await writeWorkspaceFile(
    root,
    "native-probe.txt",
    "updated\n",
    cleanSave.version,
  );
  assert.match(openSave.warning ?? "", /still had the previous file open/);
  assert.equal(await fs.readFile(file, "utf8"), "updated\n");
  const recoveryFiles = (await fs.readdir(root)).filter((name) => name.includes("aiden-recovery"));
  assert.equal(recoveryFiles.length, 1);
});

test(
  "macOS native --check-open probe detects clear and open files, fails closed on symlinks and exit 11, and falls back on exit 12",
  { skip: process.platform !== "darwin" },
  async (t) => {
    const helper = desktopLeaseHelperPath();
    await fs.access(helper);
    const root = await workspace(t);
    const file = path.join(root, "recovery.txt");
    await fs.writeFile(file, "original\n");

    assert.equal(await recoveryUse(file, { helperPath: helper }), "clear");

    const handle = await fs.open(file, "r+");
    try {
      assert.equal(await recoveryUse(file, { helperPath: helper }), "open");
    } finally {
      await handle.close();
    }
    assert.equal(await recoveryUse(file, { helperPath: helper }), "clear");

    const symlinkPath = path.join(root, "recovery-link.txt");
    await fs.symlink(file, symlinkPath);
    assert.equal(await recoveryUse(symlinkPath, { helperPath: helper }), "unknown");

    const directoryPath = path.join(root, "subdir");
    await fs.mkdir(directoryPath);
    assert.equal(await recoveryUse(directoryPath, { helperPath: helper }), "unknown");

    const failClosedHelper = path.join(root, "helper-exit-11.sh");
    await fs.writeFile(failClosedHelper, "#!/bin/sh\nexit 11\n", { mode: 0o755 });
    assert.equal(await recoveryUse(file, { helperPath: failClosedHelper }), "unknown");

    const fallbackHelper = path.join(root, "helper-exit-12.sh");
    await fs.writeFile(fallbackHelper, "#!/bin/sh\nexit 12\n", { mode: 0o755 });
    assert.equal(await recoveryUse(file, { helperPath: fallbackHelper }), "clear");
  },
);

test("resolveWorkspaceFileForReveal confines paths to regular files inside the workspace root", async (t) => {
  const root = await workspace(t);
  const outside = await workspace(t);
  await fs.mkdir(path.join(root, "src"));
  const insideFile = path.join(root, "src", "index.ts");
  await fs.writeFile(insideFile, "export {};\n");
  const outsideFile = path.join(outside, "secret.txt");
  await fs.writeFile(outsideFile, "secret\n");
  await fs.symlink(outsideFile, path.join(root, "escape.txt"));

  assert.equal(
    await resolveWorkspaceFileForReveal(root, "src/index.ts"),
    await fs.realpath(insideFile),
  );
  await assert.rejects(
    resolveWorkspaceFileForReveal(root, "../secret.txt"),
    /outside the workspace/,
  );
  await assert.rejects(resolveWorkspaceFileForReveal(root, outsideFile), /inside the workspace/);
  await assert.rejects(resolveWorkspaceFileForReveal(root, "escape.txt"), /outside the workspace/);
  await assert.rejects(resolveWorkspaceFileForReveal(root, "src"), /is not a file/);
  await assert.rejects(resolveWorkspaceFileForReveal(root, "missing.ts"));
});

test("workspace listing preserves exact numeric, directory-first, Unicode, and mixed-case sort parity", async (t) => {
  const root = await workspace(t);
  const dirs = [
    "pkg-10/sub-2",
    "pkg-10/sub-10",
    "pkg-2/sub-1",
    "pkg-2/sub-2",
    "Alpha-dir",
    "alpha-dir",
    "z-dir",
    "café-dir",
  ];
  for (const dir of dirs) {
    await fs.mkdir(path.join(root, dir), { recursive: true });
  }
  const files = [
    "a-root.txt",
    "file-1.txt",
    "file-2.txt",
    "file-10.txt",
    "file-20.txt",
    "Alpha.txt",
    "alpha.txt",
    "Beta.txt",
    "beta.txt",
    "cafe.txt",
    "café.txt",
    "α-2.txt",
    "α-10.txt",
    "pkg-2/a-file.txt",
    "pkg-2/file-2.txt",
    "pkg-2/file-10.txt",
    "pkg-2/sub-1/item-10.txt",
    "pkg-2/sub-1/item-2.txt",
    "pkg-2/sub-2/item-1.txt",
    "pkg-10/sub-2/item-1.txt",
    "pkg-10/sub-10/item-1.txt",
    "z-dir/leaf.txt",
    "café-dir/note-2.txt",
    "café-dir/note-10.txt",
  ];
  await Promise.all(files.map((rel) => fs.writeFile(path.join(root, rel), `${rel}\n`, "utf8")));

  const index = await listWorkspaceFiles(root);
  const actualPaths = index.entries.map((entry) => entry.path);

  // Reference sort using uncached localeCompare + prefix lookup for exact parity.
  const byPath = new Map(index.entries.map((entry) => [entry.path, entry] as const));
  const expectedPaths = actualPaths.slice().sort((leftPath, rightPath) => {
    const leftParts = leftPath.split("/");
    const rightParts = rightPath.split("/");
    const sharedLength = Math.min(leftParts.length, rightParts.length);
    for (let i = 0; i < sharedLength; i += 1) {
      if (leftParts[i] === rightParts[i]) continue;
      const leftDir = byPath.get(leftParts.slice(0, i + 1).join("/"))?.kind === "directory";
      const rightDir = byPath.get(rightParts.slice(0, i + 1).join("/"))?.kind === "directory";
      if (leftDir !== rightDir) return leftDir ? -1 : 1;
      return leftParts[i]!.localeCompare(rightParts[i]!, undefined, { numeric: true });
    }
    return leftParts.length - rightParts.length;
  });

  assert.deepEqual(actualPaths, expectedPaths);
  // Directories sort ahead of root files even when alphabetically later.
  assert.ok(actualPaths.indexOf("z-dir") < actualPaths.indexOf("a-root.txt"));
  // Numeric ordering beats lexicographic ordering.
  assert.ok(actualPaths.indexOf("pkg-2") < actualPaths.indexOf("pkg-10"));
  assert.ok(actualPaths.indexOf("file-2.txt") < actualPaths.indexOf("file-10.txt"));
  assert.ok(actualPaths.indexOf("α-2.txt") < actualPaths.indexOf("α-10.txt"));
});
