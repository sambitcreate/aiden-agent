import assert from "node:assert/strict";
import { mkdirSync, readlinkSync, renameSync } from "node:fs";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test, { type TestContext } from "node:test";

import { O_NOFOLLOW_ANY } from "../app-server/app-page-files.js";
import {
  DESIGN_MD_WATCH_LIMITS,
  DesignMdWatcher,
  designMdWatchLocation,
  linuxPin,
  macPinFolder,
  type DesignMdWatcherDeps,
  type WatchedFolderPin,
} from "./watcher.js";

type Recorded = {
  /** The path `watch` was called with. */
  path: string;
  /** The folder it reaches: on Linux the held folder behind `/proc/self/fd/N`, read while the pin is open. */
  real: string;
  listener: (event: string, name: string | null) => void;
  closed: boolean;
  errors: Array<(error: NodeJS.ErrnoException) => void>;
};

/** A `watch` that records each folder and lets the test fire events into it. */
function fakeWatch(hooks: { onWatch?(record: Recorded, count: number): void } = {}) {
  const records: Recorded[] = [];
  const watch: NonNullable<DesignMdWatcherDeps["watch"]> = (target, _options, listener) => {
    const record: Recorded = {
      path: target,
      real: target.startsWith("/proc/self/fd/") ? readlinkSync(target) : target,
      listener,
      closed: false,
      errors: [],
    };
    hooks.onWatch?.(record, records.length);
    records.push(record);
    return {
      close: () => {
        record.closed = true;
      },
      on: (_event, fn) => {
        record.errors.push(fn);
      },
    };
  };
  return { watch, records, open: () => records.filter((record) => !record.closed) };
}

const errno = (code: string) => Object.assign(new Error(code), { code });

/** Polls with real turns of the event loop (setTimeout is mocked): true once `condition` holds. */
async function until(condition: () => boolean, ms = 2000): Promise<void> {
  const end = Date.now() + ms;
  while (!condition()) {
    if (Date.now() > end) throw new Error("timed out waiting");
    await new Promise((resolve) => setImmediate(resolve));
  }
}

/** Lets real async work (fs, the watcher's re-locate) run for `ms` of wall-clock time. */
async function settle(ms = 60): Promise<void> {
  const end = Date.now() + ms;
  while (Date.now() < end) await new Promise((resolve) => setImmediate(resolve));
}

async function workspace(
  t: TestContext,
  tree: Record<string, string | { dir: true } | { symlink: string }> = {},
): Promise<string> {
  const ws = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "aiden-design-md-watch-")));
  t.after(() => fs.rm(ws, { recursive: true, force: true }));
  await write(ws, tree);
  return ws;
}

async function write(
  ws: string,
  tree: Record<string, string | { dir: true } | { symlink: string }>,
): Promise<void> {
  for (const [relative, value] of Object.entries(tree)) {
    const target = path.join(ws, relative);
    await fs.mkdir(path.dirname(target), { recursive: true });
    if (typeof value === "string") await fs.writeFile(target, value);
    else if ("symlink" in value) await fs.symlink(value.symlink, target);
    else await fs.mkdir(target, { recursive: true });
  }
}

const DOC = "---\nname: x\n---\n\n## Overview\n";
const canvasJson = (apps: Array<{ root: string; designMd?: string }>) =>
  JSON.stringify({ version: 1, apps });

const mockedTimers = new WeakSet<TestContext>();

function harness(t: TestContext, ws: string, overrides: Partial<DesignMdWatcherDeps> = {}) {
  if (!mockedTimers.has(t)) {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    mockedTimers.add(t);
  }
  const fake = fakeWatch();
  const events: Array<{ workspaceId: string; appRoot: string; watchFailed?: true }> = [];
  const logs: string[] = [];
  let enabled = true;
  const watcher = new DesignMdWatcher({
    platform: process.platform,
    watch: fake.watch,
    workspaceRoot: async (workspaceId) =>
      workspaceId === "ws-1" ? ws : workspaceId === "ws-2" ? `${ws}/other` : null,
    onChanged: (event) => events.push(event),
    log: (code) => logs.push(code),
    enabled: () => enabled,
    ...overrides,
  });
  t.after(() => watcher.closeAll());
  const relative = (record: Recorded) =>
    path.relative(ws, record.real).split(path.sep).join("/") || ".";
  return {
    watcher,
    fake,
    events,
    logs,
    off: () => (enabled = false),
    /** The folders watched now, workspace-relative and sorted. */
    folders: () => fake.open().map(relative).sort(),
    /** Fires one event into the open watch on `folder`. */
    fire: (folder: string, name: string | null, event = "rename") => {
      const record = fake.open().find((entry) => relative(entry) === folder);
      assert.ok(record, `no watch on ${folder}`);
      record.listener(event, name);
    },
    tick: (ms: number) => t.mock.timers.tick(ms),
  };
}

test("a located DESIGN.md watches its folder and .aiden; a change reports once 150 ms after a burst", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC, ".aiden": { dir: true } });
  const h = harness(t, ws);
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]), { failed: [] });
  // The workspace root is watched only for `.aiden`, so its removal is seen too.
  assert.deepEqual(h.folders(), [".", ".aiden", "apps/web"]);
  h.fire("apps/web", "DESIGN.md");
  h.tick(100);
  h.fire("apps/web", "DESIGN.md.tmp");
  h.fire("apps/web", "DESIGN.md");
  h.tick(100);
  h.fire("apps/web", "DESIGN.md");
  h.tick(DESIGN_MD_WATCH_LIMITS.debounceMs - 1);
  await settle();
  assert.deepEqual(h.events, [], "still inside the burst");
  h.tick(1);
  await until(() => h.events.length > 0);
  await settle();
  assert.deepEqual(h.events, [{ workspaceId: "ws-1", appRoot: "apps/web" }]);
  assert.deepEqual(h.logs, []);
});

test("a missing DESIGN.md watches the lookup path from the app root up to the workspace, at most 8 folders", async (t) => {
  const ws = await workspace(t, { "apps/web/index.html": "", "a/b/c/d/e/f/g/h/i/index.html": "" });
  const h = harness(t, ws);
  await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  assert.deepEqual(h.folders(), [".", "apps", "apps/web"]);
  h.watcher.clearChat("chat-1");
  assert.deepEqual(h.folders(), []);

  await h.watcher.set("chat-1", "ws-1", 2, ["a/b/c/d/e/f/g/h/i"]);
  // The eight nearest folders for DESIGN.md, and the workspace root for `.aiden` alone.
  assert.deepEqual(h.folders(), [
    ".",
    "a/b",
    "a/b/c",
    "a/b/c/d",
    "a/b/c/d/e",
    "a/b/c/d/e/f",
    "a/b/c/d/e/f/g",
    "a/b/c/d/e/f/g/h",
    "a/b/c/d/e/f/g/h/i",
  ]);
  h.fire(".", "DESIGN.md");
  h.tick(150);
  await settle();
  assert.deepEqual(
    h.events,
    [],
    "the root is past the eighth folder, so its DESIGN.md isn't one this watch follows",
  );
});

for (const start of ["no file at all", "a file at the workspace root"] as const) {
  test(`creating DESIGN.md in a nearer folder re-locates: the next report follows the new file (${start})`, async (t) => {
    const ws = await workspace(
      t,
      start === "no file at all"
        ? { "apps/web/index.html": "" }
        : { "apps/web/index.html": "", "DESIGN.md": DOC },
    );
    const h = harness(t, ws);
    await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
    // The nearer folders are watched even while the root's file is the one in use.
    assert.deepEqual(h.folders(), [".", "apps", "apps/web"]);
    await write(ws, { "apps/web/DESIGN.md": DOC });
    h.fire("apps/web", "DESIGN.md");
    h.tick(150);
    await until(() => h.events.length === 1);
    assert.deepEqual(
      h.folders(),
      [".", "apps/web"],
      "only the new file's folder, and the root for .aiden",
    );
    h.fire(".", "DESIGN.md");
    h.tick(150);
    await settle();
    assert.equal(h.events.length, 1, "a DESIGN.md further up is shadowed now");
    h.fire("apps/web", "DESIGN.md", "change");
    h.tick(150);
    await until(() => h.events.length === 2);
    assert.deepEqual(h.events[1], { workspaceId: "ws-1", appRoot: "apps/web" });
  });
}

test("with a canvas.json override in force, the lookup path isn't watched, and a DESIGN.md created in the app root reports nothing", async (t) => {
  const ws = await workspace(t, {
    "apps/web/index.html": "",
    "design/system.md": DOC,
    ".aiden/canvas.json": canvasJson([{ root: "apps/web", designMd: "design/system.md" }]),
  });
  const h = harness(t, ws);
  await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  assert.deepEqual(h.folders(), [".", ".aiden", "design"]);
  h.fire(".", "DESIGN.md");
  h.fire("design", "DESIGN.md");
  h.tick(150);
  await settle();
  assert.deepEqual(h.events, []);
  h.fire("design", "system.md");
  h.tick(150);
  await until(() => h.events.length === 1);
});

test("a missing .aiden/ is watched through the workspace root; a .aiden that is a link is refused", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC });
  const h = harness(t, ws);
  await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  assert.deepEqual(h.folders(), [".", "apps/web"]);
  h.fire(".", ".aiden");
  h.tick(150);
  await until(() => h.events.length === 1);

  const linked = await workspace(t, {
    "apps/web/DESIGN.md": DOC,
    "elsewhere/canvas.json": "{}",
    ".aiden": { symlink: "elsewhere" },
  });
  const l = harness(t, linked);
  assert.deepEqual(await l.watcher.set("chat-1", "ws-1", 1, ["apps/web"]), {
    failed: ["apps/web"],
  });
  assert.deepEqual(l.folders(), []);
  assert.deepEqual(l.logs, ["link"]);
});

test("a changed canvas.json override moves the watch to the new file", async (t) => {
  const ws = await workspace(t, {
    "apps/web/index.html": "",
    "design/a.md": DOC,
    "brand/b.md": DOC,
    ".aiden/canvas.json": canvasJson([{ root: "apps/web", designMd: "design/a.md" }]),
  });
  const h = harness(t, ws);
  await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  assert.deepEqual(h.folders(), [".", ".aiden", "design"]);
  await fs.writeFile(
    path.join(ws, ".aiden/canvas.json"),
    canvasJson([{ root: "apps/web", designMd: "brand/b.md" }]),
  );
  h.fire(".aiden", "canvas.json");
  h.tick(150);
  await until(() => h.events.length === 1);
  assert.deepEqual(h.folders(), [".", ".aiden", "brand"]);
  h.fire("brand", "a.md");
  h.tick(150);
  await settle();
  assert.equal(h.events.length, 1);
  h.fire("brand", "b.md");
  h.tick(150);
  await until(() => h.events.length === 2);
});

test("an event for another name in the folder reports nothing; a null file name counts as a match", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC, ".aiden": { dir: true } });
  const h = harness(t, ws);
  await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  h.fire("apps/web", "index.html");
  h.fire("apps/web", "design.md");
  h.fire(".aiden", "other.json");
  h.fire(".", "package.json");
  h.tick(150);
  await settle();
  assert.deepEqual(h.events, []);
  h.fire("apps/web", null);
  h.tick(150);
  await until(() => h.events.length === 1);
});

test("a linked app folder, a linked folder on the lookup path and a linked .aiden are refused and logged by code, never by path", async (t) => {
  const ws = await workspace(t, {
    "apps/real/DESIGN.md": DOC,
    "apps/web": { symlink: "real" },
    "packages/site/index.html": "",
    linked: { symlink: "packages" },
  });
  const h = harness(t, ws);
  // The frame still reads through the pinned reader; only the watch is refused.
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 1, ["apps/web", "linked/site"]), {
    failed: ["apps/web", "linked/site"],
  });
  assert.deepEqual(h.folders(), []);
  assert.deepEqual(h.logs, ["link", "link"]);
  for (const code of h.logs) assert.ok(!code.includes(ws) && !code.includes("/"), code);
});

test("a DESIGN.md that links to docs/design.md inside the workspace also watches docs/ for design.md", async (t) => {
  const ws = await workspace(t, {
    "docs/design.md": DOC,
    "apps/web/DESIGN.md": { symlink: "../../docs/design.md" },
  });
  const h = harness(t, ws);
  await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  assert.deepEqual(h.folders(), [".", "apps/web", "docs"]);
  h.fire("docs", "other.md");
  h.tick(150);
  await settle();
  assert.deepEqual(h.events, []);
  h.fire("docs", "design.md");
  h.tick(150);
  await until(() => h.events.length === 1);
});

test("a link whose target folder is a link is refused for that folder", async (t) => {
  const ws = await workspace(t, {
    "docs/design.md": DOC,
    "apps/web/index.html": "",
    linked: { symlink: "docs" },
  });
  const h = harness(t, ws, {
    // A locate answer that names a target through a link (locate's own real path never does).
    locate: async () => ({
      file: "apps/web/DESIGN.md",
      source: "app",
      targetFile: "linked/design.md",
      lookup: [],
    }),
  });
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]), {
    failed: ["apps/web"],
  });
  assert.deepEqual(h.folders(), []);
  assert.deepEqual(h.logs, ["link"]);
});

test("an override into design/tokens/system.md with no design/ watches the workspace root for design, then design/ for tokens once it appears, then the file's folder", async (t) => {
  const ws = await workspace(t, {
    "apps/web/index.html": "",
    ".aiden/canvas.json": canvasJson([{ root: "apps/web", designMd: "design/tokens/system.md" }]),
  });
  const h = harness(t, ws);
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]), { failed: [] });
  assert.deepEqual(h.folders(), [".", ".aiden"]);
  await fs.mkdir(path.join(ws, "design"));
  h.fire(".", "design");
  h.tick(150);
  await until(() => h.events.length === 1);
  assert.deepEqual(h.folders(), [".", ".aiden", "design"]);
  await fs.mkdir(path.join(ws, "design/tokens"));
  h.fire("design", "tokens");
  h.tick(150);
  await until(() => h.events.length === 2);
  assert.deepEqual(h.folders(), [".", ".aiden", "design/tokens"]);
  await fs.writeFile(path.join(ws, "design/tokens/system.md"), DOC);
  h.fire("design/tokens", "system.md");
  h.tick(150);
  await until(() => h.events.length === 3);
  assert.ok(
    h.events.every((event) => event.watchFailed === undefined),
    "a missing folder is a normal state",
  );
  assert.deepEqual(h.logs, []);
});

test(
  "linux: the watch is on /proc/self/fd/N, not the folder's path",
  { skip: process.platform !== "linux" },
  async (t) => {
    const ws = await workspace(t, { "apps/web/DESIGN.md": DOC });
    const h = harness(t, ws);
    await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
    assert.ok(h.fake.open().length > 0);
    for (const record of h.fake.open()) assert.match(record.path, /^\/proc\/self\/fd\/\d+$/u);
    assert.deepEqual(h.folders(), [".", "apps/web"]);
  },
);

test("a pin whose real path differs from the folder is refused, and the pin is closed", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC });
  let closed = 0;
  const h = harness(t, ws, {
    pinFolder: async (folder) => ({
      watchPath: folder,
      real: `${folder}-elsewhere`,
      close: async () => void (closed += 1),
    }),
  });
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]), {
    failed: ["apps/web"],
  });
  assert.deepEqual(h.fake.records, [], "nothing was watched");
  assert.equal(closed, 1);
  assert.deepEqual(h.logs, ["moved"]);
});

test("linuxPin maps ENOENT, ENOTDIR and ELOOP from linuxPinFolder to a refused folder and EMFILE to a failed watch", async () => {
  for (const code of ["ENOENT", "ENOTDIR", "ELOOP"]) {
    assert.deepEqual(await linuxPin("/x", async () => Promise.reject(errno(code))), {
      refused: code,
    });
  }
  assert.deepEqual(await linuxPin("/x", async () => Promise.reject(errno("EMFILE"))), {
    failed: "EMFILE",
  });
  assert.deepEqual(await linuxPin("/x", async () => Promise.reject(new Error("no code"))), {
    failed: "error",
  });
  const pinned = { watchPath: "/proc/self/fd/7", real: "/x", close: async () => undefined };
  assert.equal(await linuxPin("/x", async () => pinned), pinned);
});

test("macPinFolder opens with O_NOFOLLOW_ANY and not O_NOFOLLOW", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC });
  const flags: number[] = [];
  const folder = path.join(ws, "apps/web");
  const pin = await macPinFolder(folder, async (target, flag) => {
    flags.push(flag);
    // The real open with these flags runs in the darwin host case below.
    return fs.open(target, "r");
  });
  assert.ok(!("refused" in pin) && !("failed" in pin));
  t.after(() => pin.close());
  assert.equal(flags.length, 1);
  assert.equal(flags[0]! & O_NOFOLLOW_ANY, O_NOFOLLOW_ANY);
  assert.equal(flags[0]! & (fs.constants.O_NOFOLLOW ?? 0), 0);
  assert.equal(flags[0]! & fs.constants.O_DIRECTORY, fs.constants.O_DIRECTORY);
  assert.equal(pin.watchPath, folder);
  assert.equal(await pin.verifyAfter?.(), true);
});

test(
  "darwin: a folder swapped for another between the open and the watch is caught by verifyAfter and the watch closed",
  { skip: process.platform !== "darwin" },
  async (t) => {
    const ws = await workspace(t, { "apps/web/DESIGN.md": DOC });
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const logs: string[] = [];
    const fake = fakeWatch({
      onWatch: (record) => {
        if (!record.path.endsWith(`${path.sep}web`)) return;
        // Same name, another folder: what FSEvents now reports for is not the folder that was pinned.
        renameSync(record.path, `${record.path}-old`);
        mkdirSync(record.path);
      },
    });
    const watcher = new DesignMdWatcher({
      platform: "darwin",
      watch: fake.watch,
      pinFolder: macPinFolder,
      workspaceRoot: async () => ws,
      onChanged: () => undefined,
      log: (code) => logs.push(code),
      enabled: () => true,
    });
    t.after(() => watcher.closeAll());
    assert.deepEqual(await watcher.set("chat-1", "ws-1", 1, ["apps/web"]), {
      failed: ["apps/web"],
    });
    assert.deepEqual(fake.open(), []);
    assert.ok(
      fake.records.some((record) => record.path.endsWith(`${path.sep}web`) && record.closed),
    );
    assert.deepEqual(logs, ["moved"]);
  },
);

test("the pin is closed after the watch starts, whether verifyAfter passes or fails", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC });
  for (const passes of [true, false]) {
    const order: string[] = [];
    const h = harness(t, ws, {
      watch: (target, _options, _listener) => {
        order.push(`watch ${path.basename(target)}`);
        return { close: () => order.push(`unwatch ${path.basename(target)}`), on: () => undefined };
      },
      pinFolder: async (folder): Promise<WatchedFolderPin> => ({
        watchPath: folder,
        real: folder,
        verifyAfter: async () => {
          order.push(`verify ${path.basename(folder)}`);
          return passes || path.basename(folder) !== "web";
        },
        close: async () => void order.push(`close ${path.basename(folder)}`),
      }),
    });
    const answer = await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
    const web = order.filter((entry) => entry.endsWith(" web"));
    if (passes) {
      assert.deepEqual(answer, { failed: [] });
      assert.deepEqual(web, ["watch web", "verify web", "close web"]);
    } else {
      assert.deepEqual(answer, { failed: ["apps/web"] });
      assert.deepEqual(web, ["watch web", "verify web", "unwatch web", "close web"]);
    }
    h.watcher.closeAll();
  }
});

test("an error event on a watch after set returned closes that app root's watch for every chat and reports watchFailed once", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC, "apps/admin/DESIGN.md": DOC });
  const h = harness(t, ws);
  await h.watcher.set("chat-1", "ws-1", 1, ["apps/web", "apps/admin"]);
  await h.watcher.set("chat-2", "ws-1", 1, ["apps/web"]);
  const web = h.fake.open().filter((record) => record.real.endsWith(`${path.sep}web`));
  const before = h.fake.open().length;
  // Both of the root's handles report the failure; it is still one notice.
  for (const record of web) for (const fn of record.errors) fn(errno("ENOSPC"));
  await settle();
  assert.deepEqual(h.events, [{ workspaceId: "ws-1", appRoot: "apps/web", watchFailed: true }]);
  assert.deepEqual(h.logs, ["ENOSPC"]);
  assert.ok(h.fake.open().length < before);
  assert.deepEqual(h.folders(), [".", "apps/admin"], "the other app root keeps its watch");
  // A later set from a reopened canvas tries again.
  assert.deepEqual(await h.watcher.set("chat-2", "ws-1", 2, ["apps/web"]), { failed: [] });
  assert.deepEqual(h.folders(), [".", ".", "apps/admin", "apps/web"]);
});

test("creating .aiden/ in the workspace root moves the watch into it, and a canvas.json written there is seen", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC, "design/system.md": DOC });
  const h = harness(t, ws);
  await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  assert.deepEqual(h.folders(), [".", "apps/web"]);
  await write(ws, {
    ".aiden/canvas.json": canvasJson([{ root: "apps/web", designMd: "design/system.md" }]),
  });
  // macOS reports only the folder's own name in the root (Probe 1).
  h.fire(".", ".aiden");
  h.tick(150);
  await until(() => h.events.length === 1);
  assert.deepEqual(h.folders(), [".", ".aiden", "design"]);
  await fs.writeFile(path.join(ws, ".aiden/canvas.json"), canvasJson([]));
  h.fire(".aiden", "canvas.json");
  h.tick(150);
  await until(() => h.events.length === 2);
  assert.deepEqual(h.folders(), [".", ".aiden", "apps/web"]);
});

test("a watched .aiden/ swapped for a new one inside the debounce is pinned again: the old watch closes and the new folder's canvas.json is seen", async (t) => {
  const ws = await workspace(t, {
    "apps/web/DESIGN.md": DOC,
    ".aiden/canvas.json": canvasJson([]),
  });
  const h = harness(t, ws);
  await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  assert.deepEqual(h.folders(), [".", ".aiden", "apps/web"]);
  const relativeOf = (record: Recorded) =>
    path.relative(ws, record.real).split(path.sep).join("/") || ".";
  const before = h.fake.open().find((record) => relativeOf(record) === ".aiden")!;
  const kept = h.fake.open().filter((record) => record !== before);
  // A branch switch's rename swap: the path is the same, the folder isn't.
  await fs.rename(path.join(ws, ".aiden"), path.join(ws, ".aiden-old"));
  await write(ws, { ".aiden/canvas.json": canvasJson([]) });
  h.fire(".", ".aiden");
  h.tick(DESIGN_MD_WATCH_LIMITS.debounceMs);
  await until(() => h.events.length === 1);
  assert.equal(before.closed, true, "the old folder's watch is closed");
  assert.ok(
    kept.every((record) => !record.closed),
    "the folders that weren't replaced keep their watch",
  );
  assert.deepEqual(h.folders(), [".", ".aiden", "apps/web"]);
  const after = h.fake.open().find((record) => relativeOf(record) === ".aiden")!;
  assert.notEqual(after, before);
  await fs.writeFile(path.join(ws, ".aiden/canvas.json"), canvasJson([{ root: "apps/web" }]));
  after.listener("rename", "canvas.json");
  h.tick(DESIGN_MD_WATCH_LIMITS.debounceMs);
  await until(() => h.events.length === 2);
  assert.deepEqual(h.logs, []);
});

test("on Linux, an event naming the held folder itself pins that folder again, even when the folder at its path has the same inode", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC });
  t.mock.timers.enable({ apis: ["setTimeout"] });
  // A fd-style watch path per pin, as /proc/self/fd/N: libuv names an event about the folder itself by its last segment.
  const records: Array<{
    path: string;
    folder: string;
    listener: (event: string, name: string | null) => void;
    closed: boolean;
  }> = [];
  const folders = new Map<string, string>();
  let fd = 40;
  const events: unknown[] = [];
  const watcher = new DesignMdWatcher({
    platform: "linux",
    pinFolder: async (folder) => {
      const watchPath = `/held/fd/${(fd += 1)}`;
      folders.set(watchPath, folder);
      const held = await fs.lstat(folder);
      return {
        watchPath,
        real: folder,
        id: { dev: held.dev, ino: held.ino },
        close: async () => undefined,
      };
    },
    watch: (target, _options, listener) => {
      const record = { path: target, folder: folders.get(target)!, listener, closed: false };
      records.push(record);
      return { close: () => void (record.closed = true) };
    },
    workspaceRoot: async () => ws,
    onChanged: (event) => events.push(event),
    log: () => undefined,
    enabled: () => true,
  });
  t.after(() => watcher.closeAll());
  await watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  const web = records.find((record) => record.folder === path.join(ws, "apps/web"))!;
  web.listener("rename", path.basename(web.path));
  t.mock.timers.tick(DESIGN_MD_WATCH_LIMITS.debounceMs);
  await until(() => events.length === 1);
  assert.equal(web.closed, true);
  const open = records
    .filter((record) => !record.closed)
    .map((record) => path.relative(ws, record.folder) || ".");
  assert.deepEqual(open.sort(), [".", "apps/web"]);
});

test("two app roots opening at once can't pass the 64-folder cap together while their pins wait", async (t) => {
  // Seven deep roots watch 63 folders; two more chats each add a root while the next pins are held.
  const deep = Array.from({ length: 9 }, (_, index) => `d${index}/a/b/c/d/e/f/g`);
  const ws = await workspace(t, Object.fromEntries(deep.map((root) => [`${root}/index.html`, ""])));
  let gate: Promise<void> | null = null;
  let waiting = 0;
  let peak = 0;
  const fake = fakeWatch({ onWatch: () => void (peak = Math.max(peak, fake.open().length + 1)) });
  const h = harness(t, ws, {
    watch: fake.watch,
    pinFolder: async (folder) => {
      if (gate) {
        waiting += 1;
        await gate;
      }
      return process.platform === "linux" ? linuxPin(folder) : macPinFolder(folder);
    },
  });
  await h.watcher.set("chat-1", "ws-1", 1, deep.slice(0, 7));
  assert.equal(fake.open().length, 63);
  let open = () => undefined as void;
  gate = new Promise<void>((resolve) => {
    open = resolve;
  });
  const second = h.watcher.set("chat-2", "ws-1", 1, [deep[7]!]);
  const third = h.watcher.set("chat-3", "ws-1", 1, [deep[8]!]);
  await until(() => waiting === 2);
  gate = null;
  open();
  const answers = [await second, await third];
  assert.ok(peak <= DESIGN_MD_WATCH_LIMITS.folders, `peak ${peak}`);
  assert.ok(fake.open().length <= DESIGN_MD_WATCH_LIMITS.folders);
  assert.ok(
    answers.some((answer) => answer.failed.length === 1),
    "the cap refused a root",
  );
  assert.ok(h.logs.includes("cap"));
});

test("an event while the app root is still opening re-locates after the open, not beside it: no handle leaks and the cap counts every folder", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC, ".aiden": { dir: true } });
  let pins = 0;
  let release = () => undefined as void;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  const h = harness(t, ws, {
    pinFolder: async (folder) => {
      pins += 1;
      // The open's second folder waits, so its first is already watched and can see an event.
      if (pins === 2) await gate;
      return process.platform === "linux" ? linuxPin(folder) : macPinFolder(folder);
    },
  });
  const opening = h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  await until(() => pins === 2 && h.fake.open().length === 1);
  h.fake.open()[0]!.listener("rename", null);
  h.tick(DESIGN_MD_WATCH_LIMITS.debounceMs);
  await settle();
  release();
  assert.deepEqual(await opening, { failed: [] });
  await until(() => h.events.length > 0);
  await settle();
  // One handle per folder: a second re-locate beside the open would have pinned them twice.
  assert.deepEqual(h.folders(), [".", ".aiden", "apps/web"]);
  assert.deepEqual(h.events, [{ workspaceId: "ws-1", appRoot: "apps/web" }]);
  h.watcher.clearChat("chat-1");
  assert.deepEqual(h.folders(), [], "every handle closes with the app root");
});

test("a re-locate started straight after the open disarms a debounce armed meanwhile: one re-locate and one report, not a second at the timer", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC, ".aiden": { dir: true } });
  let pins = 0;
  let release = () => undefined as void;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  const h = harness(t, ws, {
    pinFolder: async (folder) => {
      pins += 1;
      if (pins === 2) await gate;
      return process.platform === "linux" ? linuxPin(folder) : macPinFolder(folder);
    },
  });
  const opening = h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  await until(() => pins === 2 && h.fake.open().length === 1);
  const first = h.fake.open()[0]!;
  // One burst's timer fires while the open runs (it waits for the open), then a second event arms a new one.
  first.listener("rename", null);
  h.tick(DESIGN_MD_WATCH_LIMITS.debounceMs);
  first.listener("rename", null);
  release();
  assert.deepEqual(await opening, { failed: [] });
  await until(() => h.events.length > 0);
  await settle();
  const pinsAfterRelocate = pins;
  h.tick(DESIGN_MD_WATCH_LIMITS.debounceMs);
  await settle();
  assert.deepEqual(
    h.events,
    [{ workspaceId: "ws-1", appRoot: "apps/web" }],
    "the re-locate after the open covered the second event",
  );
  assert.equal(pins, pinsAfterRelocate, "no second re-locate at the old timer");
});

test("a workspace root reached through a link is located and confined from one canonical root", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC, ".aiden": { dir: true } });
  const link = `${ws}-link`;
  await fs.symlink(ws, link);
  t.after(() => fs.rm(link, { force: true }));
  const located: string[] = [];
  const confinedFrom = new Set<string>();
  const h = harness(t, ws, {
    workspaceRoot: async (workspaceId) => (workspaceId === "ws-1" ? link : null),
    locate: async (workspaceRoot, appRoot) => {
      located.push(workspaceRoot);
      return designMdWatchLocation(workspaceRoot, appRoot);
    },
    confine: async (workspaceReal, relative) => {
      confinedFrom.add(workspaceReal);
      return {
        absolute: relative === "." ? workspaceReal : path.join(workspaceReal, relative),
        relative,
      };
    },
  });
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]), { failed: [] });
  const canonical = await fs.realpath(link);
  assert.deepEqual([...confinedFrom], [canonical]);
  // Lookup reads canvas.json and DESIGN.md under the very root the watched folders are confined to.
  assert.deepEqual(located, [canonical]);
});

test("confinedFolder's ENOENT on a waiting folder is the missing state (no failure); a link refusal refuses that folder; EACCES fails the app root's watch with its code", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC, ".aiden": { dir: true } });
  const answers: Record<string, { refused: string; config: boolean }> = {};
  const h = harness(t, ws, {
    confine: async (workspaceReal, relative) =>
      answers[relative] ?? {
        absolute: relative === "." ? workspaceReal : path.join(workspaceReal, relative),
        relative,
      },
  });
  answers[".aiden"] = { refused: "ENOENT", config: true };
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]), { failed: [] });
  assert.deepEqual(h.folders(), [".", "apps/web"]);
  h.watcher.clearChat("chat-1");

  answers[".aiden"] = { refused: "link", config: true };
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 2, ["apps/web"]), {
    failed: ["apps/web"],
  });
  delete answers[".aiden"];
  answers["apps/web"] = { refused: "EACCES", config: false };
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 3, ["apps/web"]), {
    failed: ["apps/web"],
  });
  assert.deepEqual(h.logs, ["link", "EACCES"]);
  assert.deepEqual(h.folders(), []);
  assert.deepEqual(h.events, [], "a failure while set runs is in its answer, not a broadcast");
});

test(
  "darwin: macPinFolder on a real temp folder pins it, and on a real folder whose parent is a link gives an ELOOP refusal",
  { skip: process.platform !== "darwin" },
  async (t) => {
    const ws = await workspace(t, { "real/inner/x.txt": "", linked: { symlink: "real" } });
    const pin = await macPinFolder(path.join(ws, "real/inner"));
    assert.ok("watchPath" in pin, JSON.stringify(pin));
    assert.equal(pin.real, path.join(ws, "real/inner"));
    assert.equal(await pin.verifyAfter?.(), true);
    await pin.close();
    assert.deepEqual(await macPinFolder(path.join(ws, "linked/inner")), { refused: "ELOOP" });
    assert.deepEqual(await macPinFolder(path.join(ws, "linked")), { refused: "ELOOP" });
    assert.deepEqual(await macPinFolder(path.join(ws, "gone")), { refused: "ENOENT" });
  },
);

test("two chats on one app root share one watch; it closes when the last chat's list drops it", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC, ".aiden": { dir: true } });
  const h = harness(t, ws);
  await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  await h.watcher.set("chat-2", "ws-1", 1, ["apps/web"]);
  assert.deepEqual(h.folders(), [".", ".aiden", "apps/web"], "one set of handles");
  await h.watcher.set("chat-1", "ws-1", 2, []);
  assert.deepEqual(h.folders(), [".", ".aiden", "apps/web"]);
  h.fire("apps/web", "DESIGN.md");
  h.tick(150);
  await until(() => h.events.length === 1);
  await h.watcher.set("chat-2", "ws-1", 2, []);
  assert.deepEqual(h.folders(), []);
});

test("a list whose seq isn't newer is ignored, even when it arrives while a newer one is opening", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC, "apps/admin/DESIGN.md": DOC });
  const h = harness(t, ws);
  await h.watcher.set("chat-1", "ws-1", 5, ["apps/web"]);
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 4, ["apps/admin"]), { failed: [] });
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 5, []), { failed: [] });
  assert.deepEqual(h.folders(), [".", "apps/web"]);
  // A newer list and an older one sent behind it: the newer one's set holds.
  const newer = h.watcher.set("chat-1", "ws-1", 7, ["apps/admin"]);
  const older = h.watcher.set("chat-1", "ws-1", 6, ["apps/web"]);
  await Promise.all([newer, older]);
  assert.deepEqual(h.folders(), [".", "apps/admin"]);
  // An empty list, or a clear, keeps the seq: an older non-empty list arriving late brings nothing back.
  await h.watcher.set("chat-1", "ws-1", 8, []);
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 7, ["apps/web"]), { failed: [] });
  h.watcher.clearChat("chat-1");
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 8, ["apps/web"]), { failed: [] });
  assert.deepEqual(h.folders(), []);
  await h.watcher.set("chat-1", "ws-1", 1_764_000_000_000, ["apps/web"]);
  assert.deepEqual(h.folders(), [".", "apps/web"]);
});

test("over 8 app roots per chat, or 64 folders, refuses the rest and reports them as failed", async (t) => {
  const roots = Array.from({ length: 9 }, (_, index) => `r${index}`);
  const ws = await workspace(
    t,
    Object.fromEntries(roots.map((root) => [`${root}/DESIGN.md`, DOC])),
  );
  const h = harness(t, ws);
  const answer = await h.watcher.set("chat-1", "ws-1", 1, roots);
  assert.deepEqual(answer, { failed: ["r8"] });
  assert.equal(
    new Set(h.folders().filter((folder) => folder !== ".")).size,
    DESIGN_MD_WATCH_LIMITS.appRootsPerChat,
  );

  // Deep roots with no DESIGN.md: nine folders each, so the eighth crosses 64 for the window's whole watcher.
  const deep = Array.from({ length: 8 }, (_, index) => `d${index}/a/b/c/d/e/f/g`);
  const wide = await workspace(
    t,
    Object.fromEntries(deep.map((root) => [`${root}/index.html`, ""])),
  );
  const w = harness(t, wide);
  const wideAnswer = await w.watcher.set("chat-1", "ws-1", 1, deep);
  assert.deepEqual(wideAnswer, { failed: [deep[7]] });
  assert.ok(w.fake.open().length <= DESIGN_MD_WATCH_LIMITS.folders);
  assert.deepEqual(w.logs, ["cap"]);
});

test("ENOSPC from watch closes that app root's watch and logs its code once", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC, ".aiden": { dir: true } });
  const fake = fakeWatch();
  let calls = 0;
  const h = harness(t, ws, {
    watch: (target, options, listener) => {
      calls += 1;
      if (calls === 2) throw errno("ENOSPC");
      return fake.watch(target, options, listener);
    },
  });
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]), {
    failed: ["apps/web"],
  });
  assert.deepEqual(fake.open(), [], "the handle opened before the failure is closed too");
  assert.deepEqual(h.logs, ["ENOSPC"]);
});

test("flag off: set watches nothing and clears the chat", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC });
  const h = harness(t, ws);
  await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  assert.notDeepEqual(h.folders(), []);
  h.off();
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 2, ["apps/web"]), { failed: [] });
  assert.deepEqual(h.folders(), []);
  assert.deepEqual(
    h.fake.records.filter((record) => !record.closed),
    [],
  );
});

test("forgetWorkspace and closeAll close every watch", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC, "other/apps/web/DESIGN.md": DOC });
  const h = harness(t, ws);
  await h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  await h.watcher.set("chat-2", "ws-2", 1, ["apps/web"]);
  const count = h.fake.open().length;
  h.watcher.forgetWorkspace("ws-1");
  assert.ok(h.fake.open().length > 0 && h.fake.open().length < count);
  assert.ok(h.fake.open().every((record) => record.real.startsWith(path.join(ws, "other"))));
  h.watcher.closeAll();
  assert.deepEqual(h.fake.open(), []);
});

test("a chat's watch closed while it opens leaves nothing open, and an unknown workspace fails by code", async (t) => {
  const ws = await workspace(t, { "apps/web/DESIGN.md": DOC });
  const h = harness(t, ws);
  const opening = h.watcher.set("chat-1", "ws-1", 1, ["apps/web"]);
  h.watcher.clearChat("chat-1");
  await opening;
  await settle();
  assert.deepEqual(h.fake.open(), []);
  assert.deepEqual(await h.watcher.set("chat-1", "ws-9", 2, ["apps/web"]), {
    failed: ["apps/web"],
  });
  assert.deepEqual(h.logs, ["workspace"]);
});

test("designMdWatchLocation maps locate's answer: lookup for a walk, none for an override, the target for a link", async (t) => {
  const ws = await workspace(t, {
    "DESIGN.md": DOC,
    "apps/web/index.html": "",
    "docs/design.md": DOC,
    "apps/admin/DESIGN.md": { symlink: "../../docs/design.md" },
    ".aiden/canvas.json": canvasJson([{ root: "apps/site", designMd: "design/tokens/system.md" }]),
  });
  assert.deepEqual(await designMdWatchLocation(ws, "apps/web"), {
    file: "DESIGN.md",
    source: "workspace",
    lookup: ["apps/web", "apps"],
  });
  assert.deepEqual(await designMdWatchLocation(ws, "apps/admin"), {
    file: "apps/admin/DESIGN.md",
    source: "app",
    targetFile: "docs/design.md",
    lookup: [],
  });
  assert.deepEqual(await designMdWatchLocation(ws, "apps/site"), {
    lookup: [],
    override: "design/tokens/system.md",
    overrideWait: { folder: ".", name: "design" },
  });
  await fs.rm(path.join(ws, "DESIGN.md"));
  assert.deepEqual(await designMdWatchLocation(ws, "apps/web"), {
    lookup: ["apps/web", "apps", "."],
  });
});

test("6b M6, m-r2-1, m-r2-2: refTargets watches emit designSystemChanged on canvas file events, skip refused folders, and yield budget to another root's primary DESIGN.md watch", async (t) => {
  const files: Record<string, string> = {
    "apps/a/DESIGN.md": DOC,
    "apps/b/DESIGN.md": DOC,
    "apps/a/src/components/Button.canvas.tsx": "export function Primary() { return null; }\n",
  };
  for (let i = 0; i < 60; i += 1) {
    files[`apps/b/f${i}/keep`] = "";
  }
  const ws = await workspace(t, files);

  // 1) Ref watch fires designSystemChanged when Button.canvas.tsx changes, and refused ref folder does NOT fail root watch.
  const h = harness(t, ws, {
    refTargets: async (_wsReal, appRoot) =>
      appRoot === "apps/a"
        ? [
            { folder: "apps/a/src/components", name: "Button.canvas.tsx" },
            { folder: "../outside-escape", name: "Evil.canvas.tsx" },
          ]
        : [],
  });
  assert.deepEqual(await h.watcher.set("chat-1", "ws-1", 1, ["apps/a"]), { failed: [] });
  const refRec = h.fake.open().find((rec) => rec.real.endsWith(`${path.sep}components`));
  assert.ok(refRec, "component ref folder is watched");
  refRec.listener("rename", "Button.canvas.tsx");
  t.mock.timers.tick(DESIGN_MD_WATCH_LIMITS.debounceMs + 10);
  await settle();
  assert.deepEqual(h.events, [{ workspaceId: "ws-1", appRoot: "apps/a" }]);
  h.watcher.closeAll();

  // 2) m-r2-1 two-root budget test: app A opens ref watches up to the 64-folder cap;
  // opening app B's primary DESIGN.md watches evicts app A's ref watches instead of failing app B with "cap"!
  const refDirs: Record<string, string> = {
    "apps/a/DESIGN.md": DOC,
    "apps/b/DESIGN.md": DOC,
  };
  for (let i = 0; i < 8; i += 1) {
    refDirs[`apps/a/r${i}/x`] = "";
  }
  for (let i = 0; i < 58; i += 1) {
    refDirs[`apps/p${i}/DESIGN.md`] = DOC;
  }
  const wsCap = await workspace(t, refDirs);
  const fillerLocates = Array.from({ length: 55 }, (_, i) => `apps/p${i}`);
  let nextSlot = 0;
  const hCap = harness(t, wsCap, {
    locate: async (_root, appRoot) => {
      if (appRoot === "apps/a") {
        return { file: "apps/a/DESIGN.md", source: "app", lookup: [] };
      }
      if (appRoot === "apps/b") {
        // Needs 4 primary folders (apps/b + . + .aiden if present + 2 lookup folders)
        return { file: "apps/b/DESIGN.md", source: "app", lookup: ["apps/p50", "apps/p51"] };
      }
      const batch = fillerLocates.slice(nextSlot, nextSlot + 8);
      nextSlot += 8;
      return { file: `${batch[0]}/DESIGN.md`, source: "app", lookup: batch.slice(1) };
    },
    refTargets: async (_root, appRoot) =>
      appRoot === "apps/a"
        ? Array.from({ length: 8 }, (_, i) => ({
            folder: `apps/a/r${i}`,
            name: `C${i}.canvas.tsx`,
          }))
        : [],
  });

  // Open 6 filler roots (6 × 9 = 54 primary folders) + app A (2 primary + 8 ref = 64 total, hitting the cap exactly!)
  const roots1 = ["f1", "f2", "f3", "f4", "f5", "f6", "apps/a"];
  const res1 = await hCap.watcher.set("chat-fill", "ws-1", 1, roots1);
  assert.deepEqual(res1, { failed: [] });
  assert.equal(
    hCap.fake.open().length,
    DESIGN_MD_WATCH_LIMITS.folders,
    "cap of 64 is filled using app A's ref watches",
  );

  // Now open app B on another chat: it MUST succeed by evicting app A's ref watches rather than hitting "cap"!
  const res2 = await hCap.watcher.set("chat-b", "ws-1", 1, ["apps/b"]);
  assert.deepEqual(
    res2,
    { failed: [] },
    "app A's ref watches must never cause cap failure for app B's primary DESIGN.md watch",
  );
  assert.equal(hCap.fake.open().length, DESIGN_MD_WATCH_LIMITS.folders);
  hCap.watcher.closeAll();
});
