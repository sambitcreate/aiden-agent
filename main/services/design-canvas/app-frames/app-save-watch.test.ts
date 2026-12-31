// The save watcher for running apps (design mode v2 Phase 4b, S150, S151,
// S174, S175, S181): a fake `watch` and a fake clock for the events, real
// temp folders for the walk, the links and the confinement.

import assert from "node:assert/strict";
import {
  chmodSync,
  lstatSync,
  mkdtempSync,
  mkdirSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, mock, test } from "node:test";
import { execFileSync } from "node:child_process";

import {
  parseDesignAppSaved,
  type DesignAppSaved,
} from "../../../../renderer/shared/design-canvas/app-saved.js";
import type { DesignAppPhase } from "../../../../renderer/shared/design-app.js";
import { aliasPathShapeRefused } from "../app-server/mock-app-core.js";
import {
  appSaveExcluded,
  DesignAppSaveWatcher,
  linuxPinFolder,
  readMockAliases,
  type WatchFn,
} from "./app-save-watch.js";

type FakeWatch = {
  folder: string;
  recursive: boolean;
  persistent: boolean;
  closed: boolean;
  emit(event: string, filename: string | null): void;
  fail(code: string): void;
};

let temp = "";
beforeEach(() => {
  temp = realpathSync(mkdtempSync(path.join(os.tmpdir(), "aiden-save-watch-")));
  mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1_000_000 });
});
afterEach(() => {
  mock.timers.reset();
  rmSync(temp, { recursive: true, force: true });
});

/** Real folder I/O runs on libuv's pool, slower on some hosts: wait for the state, not a count of turns. */
async function until(check: () => boolean, turns = 2000): Promise<void> {
  for (let index = 0; index < turns && !check(); index += 1)
    await new Promise((resolve) => setImmediate(resolve));
}

function folders(root: string, list: string[]): void {
  for (const folder of list) mkdirSync(path.join(root, folder), { recursive: true });
}

type Listing = Array<{ name: string; isDirectory: boolean; isSymbolicLink: boolean }>;

function harness(
  options: {
    platform?: NodeJS.Platform;
    aliases?: string[];
    enabled?: boolean;
    throwOn?: (folder: string) => string | null;
    listDirectory?: (folder: string) => Promise<Listing>;
    pinFolder?: (
      folder: string,
    ) => Promise<{ watchPath: string; real: string; close(): Promise<void> }>;
  } = {},
) {
  const watches: FakeWatch[] = [];
  const saved: DesignAppSaved[] = [];
  const logs: string[] = [];
  const stopped: Array<{ workspaceId: string; appRoot: string }> = [];
  let enabled = options.enabled ?? true;
  const watch: WatchFn = (folder, watchOptions, listener) => {
    const code = options.throwOn?.(folder);
    if (code) throw Object.assign(new Error(code), { code });
    const errors: Array<(error: NodeJS.ErrnoException) => void> = [];
    const entry: FakeWatch = {
      folder,
      recursive: watchOptions.recursive,
      persistent: watchOptions.persistent,
      closed: false,
      emit: (event, filename) => {
        if (!entry.closed) listener(event, filename);
      },
      fail: (failure) => {
        for (const handler of errors) handler(Object.assign(new Error(failure), { code: failure }));
      },
    };
    watches.push(entry);
    return {
      close: () => {
        entry.closed = true;
      },
      on: (_event: "error", handler: (error: NodeJS.ErrnoException) => void) => {
        errors.push(handler);
      },
    };
  };
  const watcher = new DesignAppSaveWatcher({
    platform: options.platform ?? "darwin",
    watch,
    workspaceRoot: async (workspaceId) =>
      workspaceId === "ws" || workspaceId === "ws-2" ? temp : null,
    readMockAliases: async () => options.aliases ?? [],
    ...(options.listDirectory ? { listDirectory: options.listDirectory } : {}),
    // The fake watch records the paths it is given, so a Linux harness pins with a stand-in that does
    // the same checks on the real folders; the /proc pin itself has its own test, on Linux.
    ...((options.platform ?? "darwin") === "linux"
      ? { pinFolder: options.pinFolder ?? pinLikeLinux }
      : {}),
    onSaved: (event) => saved.push(event),
    onStopped: (event: { workspaceId: string; appRoot: string; since: number }) =>
      stopped.push({ workspaceId: event.workspaceId, appRoot: event.appRoot }),
    log: (code) => logs.push(code),
    enabled: () => enabled,
  });
  const open = () => watches.filter((entry) => !entry.closed);
  const sync = (
    apps: Array<{ appRoot: string; phase: DesignAppPhase; mock?: true; since?: number }>,
    workspaceId = "ws",
  ) => watcher.sync({ workspaceId, apps: apps.map((app) => ({ since: 1, ...app })) as never });
  return {
    watcher,
    watches,
    open,
    saved,
    logs,
    stopped,
    sync,
    setEnabled: (value: boolean) => (enabled = value),
  };
}

test("one burst of events reports once 300 ms after the last, and a stream reports at 2 s", async () => {
  folders(temp, ["web/src"]);
  const h = harness();
  await h.sync([{ appRoot: "web", phase: "running" }]);
  const [root] = h.open();
  root!.emit("change", "src/App.tsx");
  mock.timers.tick(200);
  root!.emit("change", "src/App.tsx");
  mock.timers.tick(299);
  assert.equal(h.saved.length, 0);
  mock.timers.tick(1);
  assert.deepEqual(h.saved, [{ workspaceId: "ws", appRoot: "web", elapsedMs: 500 }]);
  // A stream of writes every 100 ms still reports, 2 s after its first event.
  for (let index = 0; index < 25; index += 1) {
    root!.emit("change", "src/App.tsx");
    mock.timers.tick(100);
  }
  assert.equal(h.saved.length, 2);
  assert.equal(h.saved[1]!.elapsedMs, 2000);
});

test("hidden segments, node_modules (any case), dist, build, out, coverage, storybook-static and editor scratch names never report", async () => {
  for (const name of [
    ".git/index",
    "src/.cache/x",
    "node_modules/react/index.js",
    "Node_Modules/x.js",
    "dist/a.js",
    "build/a.js",
    "out/a.js",
    "coverage/a.json",
    "storybook-static/a.js",
    "src/App.tsx~",
    "src/#App.tsx#",
    "src/4913",
  ]) {
    assert.equal(appSaveExcluded(`web/${name}`), true, name);
  }
  for (const name of ["src/App.tsx", "src/Build.tsx", "src/distance.ts", "DIST/a.js"])
    assert.equal(appSaveExcluded(`web/${name}`), false, name);
  folders(temp, ["web"]);
  const h = harness();
  await h.sync([{ appRoot: "web", phase: "running" }]);
  h.open()[0]!.emit("change", "node_modules/react/index.js");
  h.open()[0]!.emit("change", "src/App.tsx~");
  mock.timers.tick(3000);
  assert.equal(h.saved.length, 0);
});

test("macOS and Windows open one recursive watch at the root; Linux opens one per folder and skips excluded ones", async () => {
  folders(temp, [
    "web/src/components",
    "web/node_modules/react",
    "web/.git/objects",
    "web/dist",
    "web/public",
  ]);
  for (const platform of ["darwin", "win32"] as const) {
    const h = harness({ platform });
    await h.sync([{ appRoot: "web", phase: "running" }]);
    assert.deepEqual(
      h.open().map((entry) => [entry.folder, entry.recursive, entry.persistent]),
      [[path.join(temp, "web"), true, false]],
    );
    h.watcher.closeAll();
  }
  const linux = harness({ platform: "linux" });
  await linux.sync([{ appRoot: "web", phase: "running" }]);
  assert.deepEqual(
    linux
      .open()
      .map((entry) => path.relative(temp, entry.folder))
      .sort(),
    ["web", "web/public", "web/src", "web/src/components"],
  );
  assert.ok(linux.open().every((entry) => !entry.recursive && !entry.persistent));
  linux.watcher.closeAll();
});

test("on Linux a new folder adds a watch, and past 2 000 folders the root closes, logs once and reports nothing", async () => {
  folders(temp, ["web/src"]);
  const h = harness({ platform: "linux" });
  await h.sync([{ appRoot: "web", phase: "running" }]);
  mkdirSync(path.join(temp, "web/src/new"));
  h.open()
    .find((entry) => entry.folder.endsWith("src"))!
    .emit("rename", "new");
  // The new folder's walk does real lstat, realpath and pin calls, which can take more than a few turns on a busy machine.
  await until(() => h.open().some((entry) => entry.folder === path.join(temp, "web/src/new")));
  assert.ok(h.open().some((entry) => entry.folder === path.join(temp, "web/src/new")));
  h.watcher.closeAll();

  const big = path.join(temp, "big");
  for (let index = 0; index < 2001; index += 1)
    mkdirSync(path.join(big, `f${index}`), { recursive: true });
  const capped = harness({ platform: "linux" });
  await capped.sync([{ appRoot: "big", phase: "running" }]);
  assert.equal(capped.open().length, 0);
  assert.deepEqual(capped.logs, ["save-watch-cap"]);
  await capped.sync([{ appRoot: "big", phase: "running" }]);
  assert.deepEqual(capped.logs, ["save-watch-cap"], "the same run logs once");
});

test("ENOSPC or EMFILE from a watch closes the root's watchers, logs the code once and never throws", async () => {
  folders(temp, ["web/src", "web/lib"]);
  const h = harness({
    platform: "linux",
    throwOn: (folder) => (folder.endsWith("lib") ? "ENOSPC" : null),
  });
  await h.sync([{ appRoot: "web", phase: "running" }]);
  assert.equal(h.open().length, 0);
  assert.deepEqual(h.logs, ["save-watch-ENOSPC"]);

  const later = harness({ platform: "darwin" });
  await later.sync([{ appRoot: "web", phase: "running" }]);
  later.open()[0]!.fail("EMFILE");
  later.open()[0]?.fail("EMFILE");
  assert.equal(later.open().length, 0);
  assert.deepEqual(later.logs, ["save-watch-EMFILE"]);
  later.watches[0]!.emit("change", "src/App.tsx");
  mock.timers.tick(3000);
  assert.equal(later.saved.length, 0);
});

test("a symlinked app root, or a symlinked folder under it, is never watched", async () => {
  folders(temp, ["real/src", "web/src", "outside"]);
  symlinkSync(path.join(temp, "real"), path.join(temp, "linked"));
  symlinkSync(path.join(temp, "outside"), path.join(temp, "web/src/escape"));
  const h = harness({ platform: "linux" });
  await h.sync([{ appRoot: "linked", phase: "running" }]);
  assert.equal(h.open().length, 0);
  await h.sync([{ appRoot: "web", phase: "running" }]);
  const watched = h
    .open()
    .map((entry) => path.relative(temp, entry.folder))
    .sort();
  assert.deepEqual(watched, ["web", "web/src"]);
});

test("a mock app's aliases are watched; one refused by aliasTargetRefused, outside the workspace or linked is skipped; one inside the root isn't watched twice; at most 20", async () => {
  folders(temp, ["design-app/src", "src/renderer", "lib/ui", "secrets/.ssh", "other"]);
  symlinkSync(path.join(temp, "other"), path.join(temp, "lib/linked"));
  const h = harness({
    aliases: ["src/renderer", "design-app/src", "lib/linked", "../outside", "lib/ui", "lib/ui"],
  });
  await h.sync([{ appRoot: "design-app", phase: "running", mock: true }]);
  assert.deepEqual(
    h
      .open()
      .map((entry) => path.relative(temp, entry.folder))
      .sort(),
    ["design-app", "lib/ui", "src/renderer"],
  );
  // A save under an alias is a save of the design app.
  h.open()
    .find((entry) => entry.folder.endsWith("renderer"))!
    .emit("change", "Header.tsx");
  mock.timers.tick(300);
  assert.equal(h.saved[0]!.appRoot, "design-app");
  h.watcher.closeAll();

  const many = Array.from({ length: 25 }, (_, index) => `many/a${index}`);
  folders(temp, many);
  const capped = harness({ aliases: many });
  await capped.sync([{ appRoot: "design-app", phase: "running", mock: true }]);
  assert.equal(capped.open().length, 21, "the root and 20 aliases");
  capped.watcher.closeAll();

  // An app that isn't a mock never reads aliases.
  const plain = harness({ aliases: ["lib/ui"] });
  await plain.sync([{ appRoot: "design-app", phase: "running" }]);
  assert.equal(plain.open().length, 1);
});

test("an alias that holds the mock app's own folder is watched once, in place of the app's folder", async () => {
  folders(temp, ["packages/design-app/src", "packages/ui"]);
  const h = harness({ aliases: ["packages"] });
  await h.sync([{ appRoot: "packages/design-app", phase: "running", mock: true }]);
  assert.deepEqual(
    h.open().map((entry) => path.relative(temp, entry.folder)),
    ["packages"],
  );
  h.open()[0]!.emit("change", "design-app/src/App.tsx");
  mock.timers.tick(300);
  assert.equal(h.saved[0]!.appRoot, "packages/design-app");
});

test("aliases of /etc, C:\\x, a\\..\\b, '', 42, a file, the workspace root itself and a 21st entry are skipped, and the valid ones still load", async () => {
  for (const value of [
    "/etc",
    "C:\\x",
    "C:/x",
    "a\\..\\b",
    "",
    42,
    null,
    "a/../b",
    "a//b",
    "x".repeat(513),
  ])
    assert.equal(aliasPathShapeRefused(value), true, String(value));
  for (const value of ["src", "src/renderer", "a.b/c"])
    assert.equal(aliasPathShapeRefused(value), false, value);
  folders(temp, ["design-app", "src/ui", "valid"]);
  writeFileSync(path.join(temp, "afile"), "x");
  const entries: Record<string, unknown> = {
    a: "/etc",
    b: "C:\\x",
    c: "a\\..\\b",
    d: "",
    e: 42,
    f: "afile",
    g: ".",
    h: "src/ui",
    i: ".git",
  };
  for (let index = 0; index < 12; index += 1) entries[`pad${index}`] = "valid";
  entries.late = "src/late";
  folders(temp, ["src/late"]);
  writeFileSync(
    path.join(temp, "design-app/aiden.mock.json"),
    JSON.stringify({ version: 1, aliases: entries }),
  );
  const read = await readMockAliases(path.join(temp, "design-app"));
  assert.ok(read.includes("src/ui"));
  assert.ok(read.includes("valid"));
  assert.equal(read.includes("src/late"), false, "a 21st entry isn't read");
  for (const refused of ["/etc", "C:\\x", "a\\..\\b", "", ".git", "."])
    assert.equal(read.includes(refused), false, refused);
  const h = harness({ aliases: read });
  await h.sync([{ appRoot: "design-app", phase: "running", mock: true }]);
  // `afile` is a file, not a folder, so it isn't watched.
  assert.deepEqual(
    h
      .open()
      .map((entry) => path.relative(temp, entry.folder))
      .sort(),
    ["design-app", "src/ui", "valid"],
  );
});

test("an aiden.mock.json that is a link, a folder, a FIFO or over 64 KiB adds no aliases and never blocks", async () => {
  folders(temp, ["linked", "folder/aiden.mock.json", "big", "fifo", "elsewhere"]);
  writeFileSync(
    path.join(temp, "elsewhere/aiden.mock.json"),
    JSON.stringify({ aliases: { a: "elsewhere" } }),
  );
  symlinkSync(
    path.join(temp, "elsewhere/aiden.mock.json"),
    path.join(temp, "linked/aiden.mock.json"),
  );
  writeFileSync(
    path.join(temp, "big/aiden.mock.json"),
    JSON.stringify({ aliases: { a: "elsewhere" }, pad: "x".repeat(70 * 1024) }),
  );
  execFileSync("mkfifo", [path.join(temp, "fifo/aiden.mock.json")]);
  for (const folder of ["linked", "folder", "big", "fifo", "missing"])
    assert.deepEqual(await readMockAliases(path.join(temp, folder)), [], folder);
  assert.deepEqual(await readMockAliases(path.join(temp, "elsewhere")), ["elsewhere"]);
});

test("an event before the noteOwnWrite of the same file still names the burst, because matching is at flush", async () => {
  folders(temp, ["web"]);
  const h = harness();
  await h.sync([{ appRoot: "web", phase: "running" }]);
  h.open()[0]!.emit("change", "src/Header.tsx");
  mock.timers.tick(100);
  h.watcher.noteOwnWrite("ws", "web/src/Header.tsx");
  mock.timers.tick(300);
  assert.deepEqual(h.saved, [
    { workspaceId: "ws", appRoot: "web", elapsedMs: 400, own: { name: "Header.tsx", count: 1 } },
  ]);
});

test("a Windows event path with backslashes and a Linux subfolder event are matched workspace-relative; a null filename is a save with no name", async () => {
  folders(temp, ["web/src"]);
  const win = harness({ platform: "win32" });
  await win.sync([{ appRoot: "web", phase: "running" }]);
  win.watcher.noteOwnWrite("ws", "web/src/Header.tsx");
  win.open()[0]!.emit("change", "src\\Header.tsx");
  mock.timers.tick(300);
  assert.deepEqual(win.saved[0]!.own, { name: "Header.tsx", count: 1 });
  win.watcher.closeAll();

  const linux = harness({ platform: "linux" });
  await linux.sync([{ appRoot: "web", phase: "running" }]);
  linux.watcher.noteOwnWrite("ws", "web/src/Header.tsx");
  linux
    .open()
    .find((entry) => entry.folder.endsWith("src"))!
    .emit("change", "Header.tsx");
  mock.timers.tick(300);
  assert.deepEqual(linux.saved[0]!.own, { name: "Header.tsx", count: 1 });
  linux.open()[0]!.emit("change", null);
  mock.timers.tick(300);
  assert.deepEqual(linux.saved[1], { workspaceId: "ws", appRoot: "web", elapsedMs: 300 });
});

test("on Linux mkdir -p a/b/c watches all three under the caps, and a deleted folder gives its slot back", async () => {
  folders(temp, ["web"]);
  const h = harness({ platform: "linux" });
  await h.sync([{ appRoot: "web", phase: "running" }]);
  mkdirSync(path.join(temp, "web/a/b/c"), { recursive: true });
  h.open()[0]!.emit("rename", "a");
  await until(() => h.open().length >= 4);
  assert.deepEqual(
    h
      .open()
      .map((entry) => path.relative(temp, entry.folder))
      .sort(),
    ["web", "web/a", "web/a/b", "web/a/b/c"],
  );
  rmSync(path.join(temp, "web/a"), { recursive: true });
  h.open()
    .find((entry) => entry.folder.endsWith(path.join("a", "b", "c")))!
    .fail("ENOENT");
  await until(() => !h.open().some((entry) => entry.folder.endsWith(path.join("a", "b", "c"))));
  assert.equal(
    h.open().some((entry) => entry.folder.endsWith(path.join("a", "b", "c"))),
    false,
  );
  assert.ok(
    h.open().some((entry) => entry.folder === path.join(temp, "web")),
    "the rest stays",
  );
  assert.deepEqual(h.logs, []);
});

test("a broadcast about another app of the workspace doesn't re-open this app's watch", async () => {
  folders(temp, ["web", "docs"]);
  const h = harness();
  await h.sync([
    { appRoot: "web", phase: "running" },
    { appRoot: "docs", phase: "starting" },
  ]);
  assert.equal(h.watches.length, 1);
  await h.sync([
    { appRoot: "web", phase: "running" },
    { appRoot: "docs", phase: "running" },
  ]);
  assert.equal(h.watches.length, 2);
  assert.equal(h.watches[0]!.closed, false);
});

test("an own write within 3 s names the burst: own {name, count}; an older note or another workspace's doesn't", async () => {
  folders(temp, ["web"]);
  const h = harness();
  await h.sync([{ appRoot: "web", phase: "running" }]);
  h.watcher.noteOwnWrite("ws", "web/src/Old.tsx");
  mock.timers.tick(3500);
  h.watcher.noteOwnWrite("ws-2", "web/src/Other.tsx");
  h.watcher.noteOwnWrite("ws", "web/src/A.tsx");
  mock.timers.tick(10);
  h.watcher.noteOwnWrite("ws", "web/src/B.tsx");
  for (const name of ["src/Old.tsx", "src/Other.tsx", "src/A.tsx", "src/B.tsx"])
    h.open()[0]!.emit("change", name);
  mock.timers.tick(300);
  assert.deepEqual(h.saved[0]!.own, { name: "B.tsx", count: 2 });
});

test("an own write with a 200-character or unprintable name still gives a save the canvas accepts", async () => {
  folders(temp, ["web"]);
  const h = harness();
  await h.sync([{ appRoot: "web", phase: "running" }]);
  const long = `${"n".repeat(200)}.tsx`;
  h.watcher.noteOwnWrite("ws", `web/src/${long}`);
  h.open()[0]!.emit("change", `src/${long}`);
  mock.timers.tick(300);
  h.watcher.noteOwnWrite("ws", "web/src/\u200b\u202e");
  h.open()[0]!.emit("change", "src/\u200b\u202e");
  mock.timers.tick(300);
  assert.equal(h.saved.length, 2);
  const [named, unnamed] = h.saved.map((event) =>
    parseDesignAppSaved(JSON.parse(JSON.stringify(event))),
  );
  assert.ok(named, "the long name is clipped, not the whole save dropped");
  assert.ok(named.own!.name.startsWith("nnnn") && named.own!.name.length <= 120);
  assert.ok(unnamed, "a name that cleans to nothing leaves out own");
  assert.equal(unnamed.own, undefined);
});

test("elapsedMs is the time since the burst's first event", async () => {
  folders(temp, ["web"]);
  const h = harness();
  await h.sync([{ appRoot: "web", phase: "running" }]);
  h.open()[0]!.emit("change", "a.ts");
  mock.timers.tick(250);
  h.open()[0]!.emit("change", "a.ts");
  mock.timers.tick(300);
  assert.equal(h.saved[0]!.elapsedMs, 550);
});

test("the watch opens on running, re-opens on a new run, and closes on crashed, stopped, forgetWorkspace and closeAll, with no watcher left", async () => {
  folders(temp, ["web"]);
  const h = harness();
  await h.sync([{ appRoot: "web", phase: "starting" }]);
  assert.equal(h.watches.length, 0);
  await h.sync([{ appRoot: "web", phase: "running" }]);
  assert.equal(h.open().length, 1);
  await h.sync([{ appRoot: "web", phase: "running" }]);
  assert.equal(h.watches.length, 1, "a repeat broadcast keeps the same watch");
  await h.sync([{ appRoot: "web", phase: "crashed" }]);
  assert.equal(h.open().length, 0);
  await h.sync([{ appRoot: "web", phase: "running" }]);
  assert.equal(h.watches.length, 2, "a new run opens a new watch");
  await h.sync([]);
  assert.equal(h.open().length, 0, "an app gone from the snapshot is stopped");
  await h.sync([{ appRoot: "web", phase: "running" }]);
  h.watcher.forgetWorkspace("ws");
  assert.equal(h.open().length, 0);
  await h.sync([{ appRoot: "web", phase: "running" }]);
  h.watcher.closeAll();
  assert.equal(h.open().length, 0);
  // A burst that was waiting when the run ended reports nothing.
  await h.sync([{ appRoot: "web", phase: "running" }]);
  h.open()[0]!.emit("change", "a.ts");
  await h.sync([{ appRoot: "web", phase: "stopped" }]);
  mock.timers.tick(3000);
  assert.equal(h.saved.length, 0);
});

test("an app that stops while the Linux walk runs leaves no watcher open", async () => {
  folders(
    temp,
    Array.from({ length: 50 }, (_, index) => `web/f${index}/g`),
  );
  const h = harness({ platform: "linux" });
  const opening = h.sync([{ appRoot: "web", phase: "running" }]);
  const stopping = h.sync([{ appRoot: "web", phase: "stopped" }]);
  await Promise.all([opening, stopping]);
  for (let index = 0; index < 10; index += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.equal(h.open().length, 0);
});

/** Stands in for Linux's no-follow open: a link is refused, and the real path is the folder actually opened. */
async function pinLikeLinux(folder: string) {
  if (lstatSync(folder).isSymbolicLink())
    throw Object.assign(new Error("ELOOP"), { code: "ELOOP" });
  return { watchPath: folder, real: realpathSync(folder), close: async () => undefined };
}

test("on Linux a queued folder swapped for a link to outside the workspace before its watch opens is never watched", async () => {
  folders(temp, ["web/src", "web/lib", "outside"]);
  const listing = (folder: string): Listing => {
    if (path.relative(temp, folder) !== "web") return [];
    // The listing said src was a folder; a workspace process swaps it for a link right after.
    rmSync(path.join(temp, "web/src"), { recursive: true });
    symlinkSync(path.join(temp, "outside"), path.join(temp, "web/src"));
    // lib becomes a folder whose path now runs through a link: its real path is elsewhere.
    rmSync(path.join(temp, "web/lib"), { recursive: true });
    mkdirSync(path.join(temp, "outside/lib"));
    symlinkSync(path.join(temp, "outside/lib"), path.join(temp, "web/lib"));
    return [
      { name: "src", isDirectory: true, isSymbolicLink: false },
      { name: "lib", isDirectory: true, isSymbolicLink: false },
    ];
  };
  const h = harness({
    platform: "linux",
    listDirectory: async (folder) => listing(folder),
    pinFolder: pinLikeLinux,
  });
  await h.sync([{ appRoot: "web", phase: "running" }]);
  assert.deepEqual(
    h.open().map((entry) => path.relative(temp, entry.folder)),
    ["web"],
  );
  assert.equal(h.logs.length, 0, "a refused folder is skipped, not the end of the app's watch");
});

const failing = (code: string) => Object.assign(new Error(code), { code });

test("on Linux a root that can't be opened (EMFILE, EACCES) or opens elsewhere ends the app's watch, logs once and tells the canvas", async () => {
  for (const [failure, code] of [
    ["EMFILE", "save-watch-EMFILE"],
    ["EACCES", "save-watch-EACCES"],
    ["ENOENT", "save-watch-ENOENT"],
    ["moved", "save-watch-moved"],
  ] as const) {
    folders(temp, ["web/src"]);
    const h = harness({
      platform: "linux",
      pinFolder: async (folder) => {
        if (folder !== path.join(temp, "web")) return pinLikeLinux(folder);
        if (failure === "moved")
          return {
            watchPath: folder,
            real: path.join(temp, "elsewhere"),
            close: async () => undefined,
          };
        throw failing(failure);
      },
    });
    await h.sync([{ appRoot: "web", phase: "running" }]);
    assert.equal(h.open().length, 0, failure);
    assert.deepEqual(h.logs, [code], failure);
    assert.deepEqual(
      h.stopped,
      [{ workspaceId: "ws", appRoot: "web" }],
      `${failure}: save feedback is off, and the canvas hears it once`,
    );
    // A later snapshot of the same run neither reopens nor repeats it.
    await h.sync([{ appRoot: "web", phase: "running" }]);
    assert.equal(h.stopped.length, 1, failure);
    h.watcher.closeAll();
  }
});

test("on Linux a subfolder that went away or became a link is skipped; one that can't be opened for another reason ends the watch", async () => {
  folders(temp, ["web/gone", "web/link", "web/ok", "web/locked"]);
  const pin = (refuse: string) => async (folder: string) => {
    const name = path.basename(folder);
    if (name === "gone") throw failing("ENOENT");
    if (name === "link") throw failing("ELOOP");
    if (name === refuse) throw failing("EACCES");
    return pinLikeLinux(folder);
  };
  const races = harness({ platform: "linux", pinFolder: pin("none") });
  await races.sync([{ appRoot: "web", phase: "running" }]);
  assert.deepEqual(
    races
      .open()
      .map((entry) => path.relative(temp, entry.folder))
      .sort(),
    ["web", "web/locked", "web/ok"],
  );
  assert.deepEqual(races.logs, []);
  assert.deepEqual(races.stopped, []);
  races.watcher.closeAll();

  const locked = harness({ platform: "linux", pinFolder: pin("locked") });
  await locked.sync([{ appRoot: "web", phase: "running" }]);
  assert.equal(locked.open().length, 0);
  assert.deepEqual(locked.logs, ["save-watch-EACCES"]);
  assert.deepEqual(locked.stopped, [{ workspaceId: "ws", appRoot: "web" }]);
});

test("the cap and a watch error tell the canvas too, once per run", async () => {
  folders(temp, ["web"]);
  const h = harness({ throwOn: () => "ENOSPC" });
  await h.sync([{ appRoot: "web", phase: "running" }]);
  assert.deepEqual(h.logs, ["save-watch-ENOSPC"]);
  assert.deepEqual(h.stopped, [{ workspaceId: "ws", appRoot: "web" }]);
  // The next run tries again.
  await h.sync([{ appRoot: "web", phase: "stopped" }]);
  await h.sync([{ appRoot: "web", phase: "running" }]);
  assert.equal(h.stopped.length, 2);
});

test("an app root that is a link, a file, missing, or in a workspace with no folder ends the watch with a code and tells the canvas (S314)", async () => {
  folders(temp, ["real"]);
  symlinkSync(path.join(temp, "real"), path.join(temp, "linked"));
  writeFileSync(path.join(temp, "file"), "x");
  for (const [platform, appRoot, workspaceId, code] of [
    ["darwin", "linked", "ws", "save-watch-link"],
    ["linux", "linked", "ws", "save-watch-link"],
    ["darwin", "file", "ws", "save-watch-not-folder"],
    ["darwin", "missing", "ws", "save-watch-ENOENT"],
    ["darwin", "real", "nowhere", "save-watch-workspace"],
  ] as const) {
    const h = harness({ platform });
    await h.sync([{ appRoot, phase: "running" }], workspaceId);
    assert.equal(h.open().length, 0, `${platform} ${appRoot}`);
    assert.deepEqual(h.logs, [code], `${platform} ${appRoot}`);
    assert.deepEqual(h.stopped, [{ workspaceId, appRoot }], `${platform} ${appRoot}`);
    h.watcher.closeAll();
  }
});

test(
  "an alias that can't be read (EACCES) ends the watch; one that names a missing folder, a link or a file is still skipped (S314)",
  { skip: process.getuid?.() === 0 },
  async () => {
    folders(temp, ["design-app", "locked/inner", "lib/ui", "other"]);
    symlinkSync(path.join(temp, "other"), path.join(temp, "lib/linked"));
    writeFileSync(path.join(temp, "lib/file"), "x");
    const skipped = harness({ aliases: ["lib/missing", "lib/linked", "lib/file", "lib/ui"] });
    await skipped.sync([{ appRoot: "design-app", phase: "running", mock: true }]);
    assert.deepEqual(
      skipped
        .open()
        .map((entry) => path.relative(temp, entry.folder))
        .sort(),
      ["design-app", "lib/ui"],
    );
    assert.deepEqual(skipped.logs, []);
    skipped.watcher.closeAll();

    chmodSync(path.join(temp, "locked"), 0o000);
    try {
      const locked = harness({ aliases: ["locked/inner", "lib/ui"] });
      await locked.sync([{ appRoot: "design-app", phase: "running", mock: true }]);
      assert.equal(locked.open().length, 0);
      assert.deepEqual(locked.logs, ["save-watch-EACCES"]);
      assert.deepEqual(locked.stopped, [{ workspaceId: "ws", appRoot: "design-app" }]);
    } finally {
      chmodSync(path.join(temp, "locked"), 0o755);
    }
  },
);

test("the apps whose watch is off are kept for their run, named by the run's since, so a canvas opened later can ask; a new run clears them (S314, S325)", async () => {
  folders(temp, ["web"]);
  const h = harness({ throwOn: () => "EMFILE" });
  await h.sync([{ appRoot: "web", phase: "running", since: 100 }]);
  assert.deepEqual(h.watcher.stoppedApps("ws"), [{ appRoot: "web", since: 100 }]);
  assert.deepEqual(h.watcher.stoppedApps("ws-2"), []);
  // The same run's later snapshots keep it.
  await h.sync([{ appRoot: "web", phase: "running", since: 100 }]);
  assert.deepEqual(h.watcher.stoppedApps("ws"), [{ appRoot: "web", since: 100 }]);
  await h.sync([{ appRoot: "web", phase: "stopped", since: 150 }]);
  assert.deepEqual(h.watcher.stoppedApps("ws"), [], "the run ended");
  await h.sync([{ appRoot: "web", phase: "running", since: 200 }]);
  assert.deepEqual(
    h.watcher.stoppedApps("ws"),
    [{ appRoot: "web", since: 200 }],
    "a new run is a new notice",
  );
});

test(
  "linuxPinFolder opens a real folder with its real path and refuses a link (Linux only)",
  { skip: process.platform !== "linux" },
  async () => {
    folders(temp, ["real"]);
    symlinkSync(path.join(temp, "real"), path.join(temp, "link"));
    const pinned = await linuxPinFolder(path.join(temp, "real"));
    try {
      assert.equal(pinned.real, realpathSync(path.join(temp, "real")));
      assert.match(pinned.watchPath, /^\/proc\/self\/fd\/\d+$/u);
    } finally {
      await pinned.close();
    }
    // O_NOFOLLOW refuses the link; where a kernel (gVisor) opens it anyway, its real path still gives it away.
    const viaLink = await linuxPinFolder(path.join(temp, "link")).catch(() => null);
    if (viaLink) {
      assert.notEqual(viaLink.real, path.join(temp, "link"));
      await viaLink.close();
    }
  },
);

test("on Linux a folder listing that fails after the app stopped opens no watch on the closed app, from a new folder's walk too", async () => {
  folders(temp, ["web/new/d", "web/new/e"]);
  let failListing = null as (() => void) | null;
  const real = async (folder: string): Promise<Listing> => {
    const { readdir } = await import("node:fs/promises");
    return (await readdir(folder, { withFileTypes: true })).map((entry) => ({
      name: entry.name,
      isDirectory: entry.isDirectory(),
      isSymbolicLink: entry.isSymbolicLink(),
    }));
  };
  const h = harness({
    platform: "linux",
    listDirectory: (folder) => {
      // The app's own walk sees only `web`; the new folder's walk then waits on `d`.
      if (folder === path.join(temp, "web")) return Promise.resolve([]);
      if (folder === path.join(temp, "web/new/d"))
        return new Promise(
          (_resolve, reject) =>
            (failListing = () => reject(Object.assign(new Error("gone"), { code: "ENOENT" }))),
        );
      return real(folder);
    },
  });
  await h.sync([{ appRoot: "web", phase: "running" }]);
  h.open()[0]!.emit("rename", "new");
  await until(() => failListing !== null);
  assert.ok(failListing, "the new folder's walk is listing d");
  await h.sync([{ appRoot: "web", phase: "stopped" }]);
  assert.equal(h.open().length, 0);
  failListing!();
  // Long enough for e's walk to run, had it gone on.
  for (let index = 0; index < 200; index += 1)
    await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(
    h.open().map((entry) => path.relative(temp, entry.folder)),
    [],
    "nothing opened after the stop",
  );
});

test("flag off: sync opens nothing", async () => {
  folders(temp, ["web"]);
  const h = harness({ enabled: false });
  await h.sync([{ appRoot: "web", phase: "running" }]);
  assert.equal(h.watches.length, 0);
  h.setEnabled(true);
  await h.sync([{ appRoot: "web", phase: "running" }]);
  assert.equal(h.open().length, 1);
  h.setEnabled(false);
  await h.sync([{ appRoot: "web", phase: "running" }]);
  assert.equal(h.open().length, 0, "the flag reading off closes it");
});

test("6a (m5, m-D): board server keeps watch open, exempts confined .aiden/canvas/setup.tsx while keeping .aiden/canvas/.env and .aiden/hooks.json excluded", async () => {
  assert.equal(appSaveExcluded(".aiden/canvas/setup.tsx"), false);
  assert.equal(appSaveExcluded("apps/web/.aiden/canvas/setup.tsx"), false);
  assert.equal(appSaveExcluded(".aiden/canvas/.env"), true);
  assert.equal(appSaveExcluded(".aiden/hooks.json"), true);
  assert.equal(appSaveExcluded(".aiden/canvas.json"), true);

  for (const platform of ["darwin", "linux"] as const) {
    folders(temp, ["apps/web/src", "apps/web/.aiden/canvas", ".aiden/canvas"]);
    const h = harness({ platform });
    await h.watcher.syncBoards({
      workspaceId: "ws",
      boards: [
        {
          workspaceId: "ws",
          appRoot: "apps/web",
          phase: "running",
          since: 10,
          revision: 1,
          runtime: "app-vite",
        },
      ],
    });
    const watchedPaths = h.open().map((entry) => path.relative(temp, entry.folder));
    assert.ok(watchedPaths.includes("apps/web"), `${platform}: watches appRoot`);
    assert.ok(
      watchedPaths.includes(".aiden/canvas"),
      `${platform}: watches workspace .aiden/canvas`,
    );
    if (platform === "linux") {
      assert.ok(
        watchedPaths.includes("apps/web/.aiden/canvas"),
        "linux: explicitly watches appRoot/.aiden/canvas",
      );
    }

    const setupWatch = h
      .open()
      .find((entry) => path.relative(temp, entry.folder) === ".aiden/canvas")!;
    setupWatch.emit("change", ".env");
    mock.timers.tick(2500);
    assert.equal(h.saved.length, 0, `${platform}: .aiden/canvas/.env stays excluded`);

    const appWatch = h.open().find((entry) => path.relative(temp, entry.folder) === "apps/web")!;
    appWatch.emit("change", ".aiden/hooks.json");
    mock.timers.tick(2500);
    assert.equal(h.saved.length, 0, `${platform}: .aiden/hooks.json stays excluded`);

    setupWatch.emit("change", "setup.tsx");
    mock.timers.tick(350);
    assert.equal(h.saved.length, 1, `${platform}: .aiden/canvas/setup.tsx emits DesignAppSaved`);
    assert.equal(h.saved[0]!.appRoot, "apps/web");

    await h.watcher.syncBoards({
      workspaceId: "ws",
      boards: [
        {
          workspaceId: "ws",
          appRoot: "apps/web",
          phase: "stopped",
          since: 11,
          revision: 2,
          runtime: "app-vite",
        },
      ],
    });
    assert.equal(h.open().length, 0, `${platform}: closes when board stops and no app runs`);
  }
});
