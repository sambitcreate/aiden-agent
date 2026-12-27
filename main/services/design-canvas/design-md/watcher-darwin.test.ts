import assert from "node:assert/strict";
import { mkdirSync, readlinkSync, renameSync } from "node:fs";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test, { type TestContext } from "node:test";

import { DesignMdWatcher, macPinFolder } from "./watcher.js";

type Recorded = {
  path: string;
  real: string;
  listener: (event: string, name: string | null) => void;
  closed: boolean;
  errors: Array<(error: NodeJS.ErrnoException) => void>;
};

function fakeWatch(hooks: { onWatch?(record: Recorded, count: number): void } = {}) {
  const records: Recorded[] = [];
  const watch: NonNullable<ConstructorParameters<typeof DesignMdWatcher>[0]["watch"]> = (
    target,
    _options,
    listener,
  ) => {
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

async function workspace(
  t: TestContext,
  tree: Record<string, string | { dir: true } | { symlink: string }> = {},
): Promise<string> {
  const ws = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "aiden-design-md-watch-")));
  t.after(() => fs.rm(ws, { recursive: true, force: true }));
  for (const [relative, value] of Object.entries(tree)) {
    const target = path.join(ws, relative);
    await fs.mkdir(path.dirname(target), { recursive: true });
    if (typeof value === "string") await fs.writeFile(target, value);
    else if ("symlink" in value) await fs.symlink(value.symlink, target);
    else await fs.mkdir(target, { recursive: true });
  }
  return ws;
}

const DOC = "---\nname: x\n---\n\n## Overview\n";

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
