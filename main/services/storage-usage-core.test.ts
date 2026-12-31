// Settings → Storage: size measurement, category totals, and the safety rules
// that decide what cleanup may delete. These exercise the real functions with
// real directories, so a change that starts following symlinks, drops the
// budget, or lets a protected worktree through fails here.

import assert from "node:assert/strict";
import fsPromises, * as fs from "node:fs/promises";
import { syncBuiltinESMExports } from "node:module";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";

import { STORAGE_PROFILE_LAYOUT, storageCategoryForEntry } from "./storage-profile-inventory.js";
import {
  createStorageScanBudget,
  diskBytes,
  measurePathBytes,
  orderCategories,
  planBrowserCacheCleanup,
  planStorageCleanup,
  planThreadCleanup,
  planWorktreeCleanup,
  recheckWorktreeRemoval,
} from "./storage-usage-core.js";
import {
  assembleStorageReport,
  classifyThread,
  classifyWorktree,
  DEFAULT_STORAGE_INACTIVE_DAYS,
  emptyStorageReport,
  formatStorageBytes,
  STORAGE_PROTECTION_COPY,
  threadProtectionReason,
  worktreeProtectionReason,
  parseStorageCleanupRequest,
  storageIdleDays,
  storageInactiveCutoff,
  storageSharePercent,
  type StorageCleanupPreview,
  type StorageReport,
  type StorageThreadFacts,
  type StorageThreadView,
  type StorageWorktreeFacts,
  type StorageWorktreeView,
} from "../../renderer/shared/storage.js";

const DAY = 24 * 60 * 60 * 1_000;
const NOW = 1_800_000_000_000;

async function tempRoot(): Promise<string> {
  return fs.mkdtemp(path.join(os.tmpdir(), "aiden-storage-"));
}

async function writeFileWithBytes(file: string, bytes: number): Promise<void> {
  await fs.mkdir(path.dirname(file), { recursive: true });
  await fs.writeFile(file, Buffer.alloc(bytes, 0x61));
}

function worktreeFacts(overrides: Partial<StorageWorktreeFacts> = {}): StorageWorktreeFacts {
  return {
    workspaceId: "ws-1",
    name: "Repo · feature",
    branch: "feature",
    bytes: 1_000,
    bytesComplete: true,
    lastUsedAt: NOW - 40 * DAY,
    uncommitted: 0,
    unpushed: 0,
    active: false,
    changing: false,
    gitStateKnown: true,
    routineCount: 0,
    ...overrides,
  };
}

function threadFacts(overrides: Partial<StorageThreadFacts> = {}): StorageThreadFacts {
  return {
    chatId: "chat-1",
    title: "Old chat",
    bytes: 1_000,
    bytesComplete: true,
    imageCount: 0,
    lastUsedAt: NOW - 120 * DAY,
    active: false,
    pinned: false,
    owned: false,
    ...overrides,
  };
}

function reportWith(
  worktrees: readonly StorageWorktreeView[],
  threads: readonly StorageThreadView[] = [],
  categories: StorageReport["categories"] = [],
): StorageReport {
  return assembleStorageReport({
    categories,
    worktrees,
    threads,
    browserCacheBytes: 0,
    scan: { status: "ready", scannedAt: NOW, error: null, truncated: false },
  });
}

// ── Measurement ────────────────────────────────────────────────────────

async function allocated(file: string): Promise<number> {
  return diskBytes(await fs.lstat(file));
}

test("measurePathBytes adds regular files and skips symlinks", async () => {
  const root = await tempRoot();
  const outside = await tempRoot();
  try {
    await writeFileWithBytes(path.join(root, "measured", "a.txt"), 100);
    await writeFileWithBytes(path.join(root, "measured", "nested", "b.txt"), 250);
    // A symlink to an outside file must never be followed: a workspace link
    // could otherwise make Aiden report bytes it never wrote.
    await writeFileWithBytes(path.join(outside, "outside-target.txt"), 5_000);
    await fs.symlink(
      path.join(outside, "outside-target.txt"),
      path.join(root, "measured", "linked.txt"),
    );
    const measured = await measurePathBytes(path.join(root, "measured"), createStorageScanBudget());
    const expected =
      (await allocated(path.join(root, "measured", "a.txt"))) +
      (await allocated(path.join(root, "measured", "nested", "b.txt")));
    assert.equal(measured.bytes, expected, "only the two real files count");
    assert.equal(measured.files, 2);
    assert.equal(measured.truncated, false);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
    await fs.rm(outside, { recursive: true, force: true });
  }
});

test("a sparse file counts the space it really occupies, not its reserved size", async () => {
  // Bot computer disks are sparse: a 64 GB disk image may hold a few GB.
  const root = await tempRoot();
  try {
    const disk = path.join(root, "disk.img");
    const handle = await fs.open(disk, "w");
    await handle.truncate(512 * 1024 * 1024);
    await handle.write(Buffer.alloc(64 * 1024, 1), 0, 64 * 1024, 0);
    await handle.close();
    const measured = await measurePathBytes(root, createStorageScanBudget());
    if (process.platform !== "win32") {
      assert.ok(
        measured.bytes < 16 * 1024 * 1024,
        `a 512 MB sparse file reported ${measured.bytes} bytes`,
      );
    }
    assert.ok(measured.bytes > 0);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("a hard-linked file counts once across the whole scan", async () => {
  // Chat pictures are hard-linked, so two paths can name the same bytes.
  const root = await tempRoot();
  try {
    await writeFileWithBytes(path.join(root, "chats", "images", "aa", "picture"), 200_000);
    await fs.mkdir(path.join(root, "create-images"), { recursive: true });
    await fs.link(
      path.join(root, "chats", "images", "aa", "picture"),
      path.join(root, "create-images", "picture"),
    );
    const one = await allocated(path.join(root, "chats", "images", "aa", "picture"));
    const budget = createStorageScanBudget();
    const chats = await measurePathBytes(path.join(root, "chats"), budget);
    const images = await measurePathBytes(path.join(root, "create-images"), budget);
    assert.equal(chats.bytes + images.bytes, one, "the second path adds nothing");
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("measurePathBytes skips excluded directories so each worktree is measured once", async () => {
  const root = await tempRoot();
  try {
    await writeFileWithBytes(path.join(root, "worktrees", "repo-1", "tree-a", "big.bin"), 300_000);
    await writeFileWithBytes(path.join(root, "worktrees", "orphan.bin"), 10_000);
    const tree = path.join(root, "worktrees", "repo-1", "tree-a");
    const rest = await measurePathBytes(path.join(root, "worktrees"), createStorageScanBudget(), {
      exclude: new Set([tree]),
    });
    assert.equal(rest.bytes, await allocated(path.join(root, "worktrees", "orphan.bin")));
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("a folder too deep to measure marks the result partial but the rest is still counted", async () => {
  const root = await tempRoot();
  try {
    // Several shallow folders around one deep one, so whichever order the walk
    // takes, every shallow file is reached after the deep folder is skipped.
    const shallow = ["a", "b", "c", "d"].map((name) => path.join(root, name, "file.bin"));
    for (const file of shallow) await writeFileWithBytes(file, 20_000);
    await writeFileWithBytes(path.join(root, "deep", "one", "two", "three", "hidden.bin"), 500_000);
    const measured = await measurePathBytes(root, createStorageScanBudget(), { depthLimit: 1 });
    assert.equal(measured.truncated, true, "a skipped folder means the size is a minimum");
    let expected = 0;
    for (const file of shallow) expected += await allocated(file);
    assert.equal(measured.bytes, expected);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("measurePathBytes reports a missing path as zero without throwing", async () => {
  const root = await tempRoot();
  try {
    const measured = await measurePathBytes(path.join(root, "absent"), createStorageScanBudget());
    assert.deepEqual(measured, { bytes: 0, files: 0, truncated: false });
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("a scan budget stops the walk and marks the total as a floor", async () => {
  const root = await tempRoot();
  try {
    for (let index = 0; index < 12; index += 1) {
      await writeFileWithBytes(path.join(root, `file-${index}.txt`), 10);
    }
    const budget = createStorageScanBudget({
      limits: { maxEntries: 3, maxDurationMs: 60_000 },
    });
    const measured = await measurePathBytes(root, budget);
    assert.equal(measured.truncated, true, "the walk stopped when the entry cap was hit");
    assert.ok(measured.bytes < 120, "an incomplete walk cannot report the full total");
    assert.equal(budget.truncated, true);
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("the scan budget also expires on elapsed time", () => {
  let clock = 0;
  const budget = createStorageScanBudget({
    limits: { maxEntries: 1_000, maxDurationMs: 5 },
    now: () => clock,
  });
  assert.equal(budget.exhausted(), false);
  assert.equal(budget.remainingMs?.(), 5);
  clock = 10;
  assert.equal(budget.exhausted(), true);
  assert.equal(budget.remainingMs?.(), 0);
  assert.equal(budget.truncated, true);
});

test("measurePathBytes produces identical byte totals, hard-link attribution, and onFile order at concurrency 1 and bounded concurrency", async () => {
  // The level-by-level walk is breadth-first, so this pins determinism that is
  // stable under concurrency, not byte-for-byte parity with the old depth-first order.
  const root = await tempRoot();
  try {
    for (let dirIndex = 0; dirIndex < 20; dirIndex += 1) {
      const dirName = `dir-${String(dirIndex).padStart(2, "0")}`;
      for (let fileIndex = 0; fileIndex < 4; fileIndex += 1) {
        await writeFileWithBytes(
          path.join(root, dirName, `file-${fileIndex}.bin`),
          1_024 + dirIndex * 64 + fileIndex * 16,
        );
      }
    }
    // Hard-linked files across directories: the lexicographically earlier directory must win.
    const sharedSource = path.join(root, "dir-02", "shared.bin");
    await writeFileWithBytes(sharedSource, 16_384);
    await fs.link(sharedSource, path.join(root, "dir-15", "shared-copy.bin"));
    await fs.link(sharedSource, path.join(root, "dir-00", "aaa-earliest-link.bin"));
    // Symlink must never be counted in either mode.
    await fs.symlink(sharedSource, path.join(root, "dir-01", "symlink.bin"));

    const serialFiles: Array<[string, number]> = [];
    const serialBudget = createStorageScanBudget();
    const serial = await measurePathBytes(root, serialBudget, {
      directoryConcurrency: 1,
      fileConcurrency: 1,
      onFile: (filePath, bytes) => serialFiles.push([path.relative(root, filePath), bytes]),
    });

    const boundedFiles: Array<[string, number]> = [];
    const boundedBudget = createStorageScanBudget();
    const bounded = await measurePathBytes(root, boundedBudget, {
      directoryConcurrency: 16,
      fileConcurrency: 32,
      onFile: (filePath, bytes) => boundedFiles.push([path.relative(root, filePath), bytes]),
    });

    assert.deepEqual(bounded, serial);
    assert.deepEqual(boundedFiles, serialFiles);
    assert.equal(boundedBudget.entries, serialBudget.entries);
    // Earliest link in dir-00 gets credited; later hard links in dir-02 and dir-15 do not.
    assert.ok(boundedFiles.some(([rel]) => rel === path.join("dir-00", "aaa-earliest-link.bin")));
    assert.ok(!boundedFiles.some(([rel]) => rel === path.join("dir-02", "shared.bin")));
    assert.ok(!boundedFiles.some(([rel]) => rel === path.join("dir-15", "shared-copy.bin")));
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("measurePathBytes defaults bound concurrent directory reads and file stats", async (t) => {
  const root = await tempRoot();
  try {
    for (let dirIndex = 0; dirIndex < 24; dirIndex += 1) {
      const dir = path.join(root, `dir-${String(dirIndex).padStart(2, "0")}`);
      await fs.mkdir(dir, { recursive: true });
      for (let fileIndex = 0; fileIndex < 8; fileIndex += 1) {
        await fs.writeFile(path.join(dir, `file-${fileIndex}.bin`), "x");
      }
    }
    const originalReaddir = fsPromises.readdir;
    const originalLstat = fsPromises.lstat;
    let activeReaddir = 0;
    let peakReaddir = 0;
    let activeLstat = 0;
    let peakLstat = 0;
    const wait = () => new Promise<void>((resolve) => setTimeout(resolve, 5));
    t.mock.method(fsPromises, "readdir", (async (...args: unknown[]) => {
      activeReaddir += 1;
      peakReaddir = Math.max(peakReaddir, activeReaddir);
      try {
        await wait();
        return await Reflect.apply(originalReaddir, fsPromises, args);
      } finally {
        activeReaddir -= 1;
      }
    }) as unknown as typeof fsPromises.readdir);
    t.mock.method(fsPromises, "lstat", (async (...args: unknown[]) => {
      activeLstat += 1;
      peakLstat = Math.max(peakLstat, activeLstat);
      try {
        await wait();
        return await Reflect.apply(originalLstat, fsPromises, args);
      } finally {
        activeLstat -= 1;
      }
    }) as unknown as typeof fsPromises.lstat);
    syncBuiltinESMExports();
    try {
      const measured = await measurePathBytes(root, createStorageScanBudget());
      assert.equal(measured.truncated, false);
      assert.equal(measured.files, 24 * 8);
      assert.ok(peakReaddir > 1, `expected concurrent directory reads, saw peak ${peakReaddir}`);
      assert.ok(peakReaddir <= 16, `expected default directory bound <= 16, saw ${peakReaddir}`);
      assert.ok(peakLstat > 1, `expected concurrent file stats, saw peak ${peakLstat}`);
      assert.ok(peakLstat <= 32, `expected default file bound <= 32, saw ${peakLstat}`);
    } finally {
      t.mock.restoreAll();
      syncBuiltinESMExports();
    }
  } finally {
    await fs.rm(root, { recursive: true, force: true });
  }
});

test("category totals list every category once, adding up entries of the same category", () => {
  const ordered = orderCategories([
    { id: "logs", bytes: 40, itemCount: 2 },
    { id: "logs", bytes: 10, itemCount: 1 },
  ]);
  assert.equal(new Set(ordered.map((entry) => entry.id)).size, ordered.length);
  assert.equal(ordered.length, 9);
  assert.equal(ordered.find((entry) => entry.id === "logs")?.bytes, 50);
  assert.equal(ordered.find((entry) => entry.id === "logs")?.itemCount, 3);
  assert.equal(ordered.find((entry) => entry.id === "worktrees")?.bytes, 0);
});

test("the report total is the sum of its categories, and items are sorted by size", () => {
  const report = assembleStorageReport({
    categories: [
      { id: "threads", bytes: 700, itemCount: 3 },
      { id: "worktrees", bytes: 300, itemCount: 1 },
    ],
    worktrees: [
      classifyWorktree(worktreeFacts({ bytes: 10 }), NOW),
      classifyWorktree(worktreeFacts({ workspaceId: "ws-2", bytes: 90 }), NOW),
    ],
    threads: [classifyThread(threadFacts({ bytes: 5 }), NOW)],
    browserCacheBytes: 0,
    scan: { status: "ready", scannedAt: NOW, error: null, truncated: false },
  });
  assert.equal(report.totalBytes, 1_000);
  assert.deepEqual(
    report.worktrees.map((entry) => entry.workspaceId),
    ["ws-2", "ws-1"],
  );
});

test("an empty report still lists every category so the bar has a stable shape", () => {
  const report = emptyStorageReport({
    status: "idle",
    scannedAt: null,
    error: null,
    truncated: false,
  });
  assert.equal(report.totalBytes, 0);
  assert.equal(report.categories.length, 9);
});

// ── Sizes and percentages ──────────────────────────────────────────────

test("byte sizes use decimal units and never say 0 for a non-empty category", () => {
  assert.equal(formatStorageBytes(0), "0 KB");
  assert.equal(formatStorageBytes(999), "999 B");
  assert.equal(formatStorageBytes(1_500), "2 KB");
  assert.equal(formatStorageBytes(2_400_000), "2.4 MB");
  assert.equal(formatStorageBytes(150_000_000), "150 MB");
  assert.equal(formatStorageBytes(2_500_000_000), "2.50 GB");
});

test("a category's share of the bar adds up and is never above 100 percent", () => {
  assert.equal(storageSharePercent(0, 100), 0);
  assert.equal(storageSharePercent(50, 0), 0);
  assert.equal(storageSharePercent(25, 100), 25);
  assert.equal(storageSharePercent(200, 100), 100);
  const quarters = [25, 25, 25, 25].map((bytes) => storageSharePercent(bytes, 100));
  assert.equal(
    quarters.reduce((total, value) => total + value, 0),
    100,
  );
});

test("idle days floor at zero and unknown use stays unknown", () => {
  assert.equal(storageIdleDays(null, NOW), null);
  assert.equal(storageIdleDays(0, NOW), null);
  assert.equal(storageIdleDays(NOW + DAY, NOW), 0);
  assert.equal(storageIdleDays(NOW - 3 * DAY, NOW), 3);
  assert.equal(storageInactiveCutoff(14, NOW), NOW - 14 * DAY);
});

// ── Worktree safety rules ──────────────────────────────────────────────

test("a clean, idle worktree is removable and carries its branch and idle time", () => {
  const view = classifyWorktree(worktreeFacts(), NOW);
  assert.equal(view.protected, false);
  assert.equal(view.protectionReason, undefined);
  assert.equal(view.branch, "feature");
  assert.equal(view.idleDays, 40);
});

test("uncommitted changes protect a worktree", () => {
  const view = classifyWorktree(worktreeFacts({ uncommitted: 2 }), NOW);
  assert.equal(view.protected, true);
  assert.equal(view.protectionReason, "uncommitted");
});

test("unpushed commits protect a worktree", () => {
  const view = classifyWorktree(worktreeFacts({ unpushed: 1 }), NOW);
  assert.equal(view.protected, true);
  assert.equal(view.protectionReason, "unpushed");
});

test("a worktree a chat is using, or Aiden is changing, is protected", () => {
  assert.equal(classifyWorktree(worktreeFacts({ active: true }), NOW).protectionReason, "active");
  assert.equal(
    classifyWorktree(worktreeFacts({ changing: true }), NOW).protectionReason,
    "changing",
  );
});

test("a worktree whose Git state could not be read is never treated as safe", () => {
  // Unknown state is the one case where "no local work" could be a lie: the
  // scan failed, so cleanup keeps the worktree rather than guessing.
  const view = classifyWorktree(worktreeFacts({ gitStateKnown: false }), NOW);
  assert.equal(view.protected, true);
  assert.equal(view.protectionReason, "unknown-git-state");
  assert.equal(
    worktreeProtectionReason(worktreeFacts({ gitStateKnown: false })),
    "unknown-git-state",
  );
});

test("a worktree whose Git check was skipped by the budget gets its own kept reason", () => {
  const view = classifyWorktree(
    worktreeFacts({ gitStateKnown: false, gitStateSkipped: true }),
    NOW,
  );
  assert.equal(view.protected, true);
  assert.equal(view.protectionReason, "unchecked-git-state");
  assert.match(
    STORAGE_PROTECTION_COPY["unchecked-git-state"],
    /didn’t check its Git state/u,
    "a skipped probe must not claim Aiden tried to read and failed",
  );
});

test("a worktree a scheduled task runs in is kept, and so is every worktree when tasks can't be read", () => {
  // Removing the workspace would stop its scheduled tasks for good.
  assert.equal(
    classifyWorktree(worktreeFacts({ routineCount: 2 }), NOW).protectionReason,
    "routine",
  );
  assert.equal(
    classifyWorktree(worktreeFacts({ routineCount: null }), NOW).protectionReason,
    "unknown-routines",
  );
  assert.equal(recheckWorktreeRemoval(worktreeFacts({ routineCount: 1 })), "routine");
});

test("local work outranks an activity reason, so the caption names what the person must fix", () => {
  assert.equal(
    worktreeProtectionReason(worktreeFacts({ active: true, uncommitted: 1 })),
    "active",
    "an active worktree says so first",
  );
  assert.equal(
    worktreeProtectionReason(worktreeFacts({ uncommitted: 1, unpushed: 3 })),
    "uncommitted",
  );
});

// ── Thread safety rules ────────────────────────────────────────────────

test("a stale thread with no owner is deletable; pinned and owned ones are not", () => {
  assert.equal(classifyThread(threadFacts(), NOW).protected, false);
  assert.equal(threadProtectionReason(threadFacts({ pinned: true })), "pinned");
  assert.equal(threadProtectionReason(threadFacts({ owned: true })), "owned");
  assert.equal(threadProtectionReason(threadFacts({ active: true })), "active");
});

// ── Cleanup planning ───────────────────────────────────────────────────

test("worktree cleanup removes only idle, clean worktrees and explains every skip", () => {
  const worktrees = [
    classifyWorktree(worktreeFacts({ workspaceId: "idle", bytes: 4_000 }), NOW),
    classifyWorktree(worktreeFacts({ workspaceId: "dirty", uncommitted: 3, bytes: 3_000 }), NOW),
    classifyWorktree(worktreeFacts({ workspaceId: "unpushed", unpushed: 2, bytes: 2_000 }), NOW),
    classifyWorktree(
      worktreeFacts({ workspaceId: "recent", lastUsedAt: NOW - 2 * DAY, bytes: 1_000 }),
      NOW,
    ),
    classifyWorktree(worktreeFacts({ workspaceId: "busy", active: true, bytes: 500 }), NOW),
  ];
  const plan = planWorktreeCleanup(worktrees, { inactiveDays: 14, now: NOW });
  assert.deepEqual(
    plan.items.map((item) => item.id),
    ["idle"],
  );
  assert.equal(plan.totalBytes, 4_000);
  assert.deepEqual(
    plan.skipped.map((entry) => [entry.id, entry.reason]),
    [
      ["dirty", "uncommitted"],
      ["unpushed", "unpushed"],
      ["busy", "active"],
    ],
  );
  // Nothing is both removed and kept.
  const removed = new Set(plan.items.map((item) => item.id));
  assert.ok(plan.skipped.every((entry) => !removed.has(entry.id)));
});

test("naming a protected worktree explicitly still keeps it", () => {
  // The renderer only sends ids the preview listed, but a stale window can send
  // anything; the plan re-checks protection regardless of selection.
  const worktrees = [
    classifyWorktree(worktreeFacts({ workspaceId: "dirty", uncommitted: 1 }), NOW),
  ];
  const plan = planWorktreeCleanup(worktrees, {
    inactiveDays: 7,
    now: NOW,
    targetIds: ["dirty"],
  });
  assert.equal(plan.items.length, 0);
  assert.equal(plan.skipped[0]?.reason, "uncommitted");
});

test("an explicitly chosen item is removable even when it was used recently", () => {
  // Per-item delete names one worktree the person picked, so the window does
  // not apply; the protection rules still do.
  const worktrees = [
    classifyWorktree(worktreeFacts({ workspaceId: "warm", lastUsedAt: NOW - DAY }), NOW),
  ];
  const explicit = planWorktreeCleanup(worktrees, {
    inactiveDays: 14,
    now: NOW,
    targetIds: ["warm"],
  });
  assert.deepEqual(
    explicit.items.map((item) => item.id),
    ["warm"],
  );
  const idleWindow = planWorktreeCleanup(worktrees, { inactiveDays: 14, now: NOW });
  assert.equal(idleWindow.items.length, 0);
});

test("an explicitly chosen pinned thread is still kept", () => {
  const threads = [
    classifyThread(
      threadFacts({ chatId: "pinned", pinned: true, lastUsedAt: NOW - 400 * DAY }),
      NOW,
    ),
  ];
  const plan = planThreadCleanup(threads, { inactiveDays: 30, now: NOW, targetIds: ["pinned"] });
  assert.equal(plan.items.length, 0);
  assert.equal(plan.skipped[0]?.reason, "pinned");
});

test("chat cleanup never sweeps: without a named chat nothing is planned", () => {
  const threads = [
    classifyThread(threadFacts({ chatId: "old", bytes: 800, lastUsedAt: NOW - 900 * DAY }), NOW),
    classifyThread(threadFacts({ chatId: "pinned", pinned: true }), NOW),
  ];
  const sweep = planThreadCleanup(threads, { inactiveDays: 7, now: NOW });
  assert.equal(sweep.items.length, 0);
  assert.equal(sweep.skipped.length, 0);
  const named = planThreadCleanup(threads, { inactiveDays: 7, now: NOW, targetIds: ["old"] });
  assert.deepEqual(
    named.items.map((item) => item.id),
    ["old"],
  );
  assert.equal(named.totalBytes, 800);
});

test("a default plan for each action reaches the right categories", () => {
  const report = reportWith(
    [classifyWorktree(worktreeFacts(), NOW)],
    [classifyThread(threadFacts(), NOW)],
    [
      { id: "worktrees", bytes: 1_000, itemCount: 1 },
      { id: "threads", bytes: 2_000, itemCount: 1 },
      { id: "logs", bytes: 300, itemCount: 4 },
    ],
  );
  const worktrees = planStorageCleanup(
    { action: "remove-worktrees", inactiveDays: DEFAULT_STORAGE_INACTIVE_DAYS },
    report,
    NOW,
  );
  assert.equal(worktrees.items.length, 1);
  const threads = planStorageCleanup(
    {
      action: "delete-threads",
      inactiveDays: DEFAULT_STORAGE_INACTIVE_DAYS,
      targetIds: ["chat-1"],
    },
    report,
    NOW,
  );
  assert.equal(threads.items.length, 1);
  const logs = planStorageCleanup({ action: "clear-logs", inactiveDays: 14 }, report, NOW);
  assert.equal(logs.totalBytes, 300);
  assert.equal(logs.items[0]?.detail, "4 files");
  assert.equal(logs.skipped.length, 0);
});

test("log cleanup offers nothing when there is nothing to clear", () => {
  const report = reportWith([], [], [{ id: "logs", bytes: 0, itemCount: 0 }]);
  const plan = planStorageCleanup({ action: "clear-logs", inactiveDays: 14 }, report, NOW);
  assert.equal(plan.items.length, 0);
  assert.equal(plan.totalBytes, 0);
});

test("every planned item has a positive-or-zero size and a label, so the dialog can list it", () => {
  const previews: StorageCleanupPreview[] = [
    planWorktreeCleanup([classifyWorktree(worktreeFacts(), NOW)], { inactiveDays: 14, now: NOW }),
    planThreadCleanup([classifyThread(threadFacts(), NOW)], {
      inactiveDays: 30,
      now: NOW,
      targetIds: ["chat-1"],
    }),
    planBrowserCacheCleanup(14, 5_000),
    planStorageCleanup(
      { action: "clear-logs", inactiveDays: 14 },
      reportWith([], [], [{ id: "logs", bytes: 12, itemCount: 1 }]),
      NOW,
    ),
  ];
  for (const preview of previews) {
    for (const item of preview.items) {
      assert.ok(item.label.length > 0, "an item without a label cannot be reviewed");
      assert.ok(item.bytes >= 0);
      assert.ok(["worktree", "thread", "logs", "browser-cache"].includes(item.kind));
    }
    assert.equal(
      preview.totalBytes,
      preview.items.reduce((total, item) => total + item.bytes, 0),
    );
  }
});

test("browser cache cleanup offers the cached share only, and nothing when it is empty", () => {
  assert.equal(planBrowserCacheCleanup(14, 0).items.length, 0);
  const plan = planStorageCleanup(
    { action: "clear-browser-cache", inactiveDays: 14 },
    {
      ...reportWith([], [], [{ id: "browser", bytes: 9_000, itemCount: 3 }]),
      browserCacheBytes: 4_000,
    },
    NOW,
  );
  assert.equal(plan.totalBytes, 4_000, "sign-ins and site data are not part of what it frees");
  assert.equal(plan.totalComplete, true);
  const partial = planStorageCleanup(
    { action: "clear-browser-cache", inactiveDays: 14 },
    {
      ...reportWith([], [], [{ id: "browser", bytes: 9_000, itemCount: 3, complete: false }]),
      browserCacheBytes: 4_000,
    },
    NOW,
  );
  assert.equal(
    partial.totalComplete,
    false,
    "a partly measured browser profile makes the cache amount a minimum",
  );
});

test("categories measured in several pieces are complete only when every piece is", () => {
  const ordered = orderCategories([
    { id: "browser", bytes: 1_000, itemCount: 1 },
    { id: "browser", bytes: 2_000, itemCount: 2, complete: false },
    { id: "logs", bytes: 500, itemCount: 1 },
  ]);
  assert.deepEqual(
    ordered.find((category) => category.id === "browser"),
    {
      id: "browser",
      bytes: 3_000,
      itemCount: 3,
      complete: false,
    },
  );
  assert.equal(ordered.find((category) => category.id === "logs")?.complete, true);
});

test("a worktree measured only partly marks the preview's total as a minimum", () => {
  const plan = planWorktreeCleanup(
    [classifyWorktree(worktreeFacts({ bytesComplete: false }), NOW)],
    { inactiveDays: 14, now: NOW },
  );
  assert.equal(plan.items.length, 1);
  assert.equal(plan.totalComplete, false);
});

test("rechecking a worktree right before removal keeps anything that changed", () => {
  assert.equal(recheckWorktreeRemoval(worktreeFacts()), null);
  assert.equal(recheckWorktreeRemoval(worktreeFacts({ uncommitted: 1 })), "uncommitted");
  assert.equal(recheckWorktreeRemoval(worktreeFacts({ unpushed: 4 })), "unpushed");
  assert.equal(
    recheckWorktreeRemoval(worktreeFacts({ gitStateKnown: false })),
    "unknown-git-state",
  );
});

// ── Request parsing ────────────────────────────────────────────────────

test("cleanup requests parse strictly and default their window", () => {
  assert.deepEqual(parseStorageCleanupRequest({ action: "clear-logs" }), {
    action: "clear-logs",
    inactiveDays: DEFAULT_STORAGE_INACTIVE_DAYS,
  });
  assert.deepEqual(
    parseStorageCleanupRequest({
      action: "delete-threads",
      inactiveDays: 90,
      targetIds: ["a", "a"],
    }),
    { action: "delete-threads", inactiveDays: 90, targetIds: ["a"] },
  );
  assert.deepEqual(
    parseStorageCleanupRequest({ action: "remove-worktrees", targetIds: ["a", "a", "b"] }),
    {
      action: "remove-worktrees",
      inactiveDays: DEFAULT_STORAGE_INACTIVE_DAYS,
      targetIds: ["a", "b"],
    },
  );
  // Chats are only ever deleted one at a time.
  for (const sweep of [
    { action: "delete-threads" },
    { action: "delete-threads", targetIds: ["a", "b"] },
  ]) {
    assert.throws(() => parseStorageCleanupRequest(sweep), /one at a time/u);
  }
  for (const bad of [
    null,
    [],
    { action: "delete-everything" },
    { action: "clear-logs", inactiveDays: 3 },
    { action: "clear-logs", targetIds: "x" },
    { action: "clear-logs", targetIds: [""] },
    { action: "clear-logs", targetIds: [1] },
  ]) {
    assert.throws(
      () => parseStorageCleanupRequest(bad),
      /storage cleanup|cleanup selection|inactivity/i,
      JSON.stringify(bad),
    );
  }
});

test("STORAGE_PROFILE_LAYOUT explicitly classifies mcp-tool-catalog-cache.json under other app data", () => {
  assert.equal(STORAGE_PROFILE_LAYOUT["mcp-tool-catalog-cache.json"], "other");
  assert.equal(storageCategoryForEntry("mcp-tool-catalog-cache.json"), "other");
});

test("STORAGE_PROFILE_LAYOUT and storageCategoryForEntry classify schedule-runs SQLite, .last-good, .v{N}, and migrated/corrupt companions", () => {
  assert.equal(STORAGE_PROFILE_LAYOUT["schedules.json"], "other");
  assert.equal(STORAGE_PROFILE_LAYOUT["schedules.json.last-good"], "other");
  assert.equal(STORAGE_PROFILE_LAYOUT["schedule-runs-v1.sqlite"], "other");
  assert.equal(STORAGE_PROFILE_LAYOUT["schedule-runs-v1.sqlite-wal"], "other");
  assert.equal(STORAGE_PROFILE_LAYOUT["schedule-runs-v1.sqlite-shm"], "other");

  assert.equal(storageCategoryForEntry("schedules.json.v1"), "other");
  assert.equal(storageCategoryForEntry("schedules.json.v1.last-good"), "other");
  assert.equal(storageCategoryForEntry("schedule-runs.json.migrated-v1-1700000000"), "other");
  assert.equal(storageCategoryForEntry("schedule-runs.json.corrupt-1700000000-abcd1234"), "other");
  assert.equal(
    storageCategoryForEntry("schedule-runs-v1.sqlite.corrupt-1700000000-abcd1234"),
    "other",
  );
  // Versioned backup/shadow companions of threads stores stay in threads.
  assert.equal(storageCategoryForEntry("pi-runtime-effects.json.last-good"), "threads");
  assert.equal(storageCategoryForEntry("pi-runtime-effects.json.v1"), "threads");
  assert.equal(storageCategoryForEntry("pi-runtime-effects.json.v1.last-good"), "threads");
});
