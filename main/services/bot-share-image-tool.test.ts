import assert from "node:assert/strict";
import fsPromises from "node:fs/promises";
import * as fs from "node:fs/promises";
import { syncBuiltinESMExports } from "node:module";
import os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { ForegroundReadOperations } from "./foreground-read-scope.js";
import { createShareImageTool } from "./share-image-tool.js";

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==",
  "base64",
);

test("Bot share_image is pinned to the exact managed home", async () => {
  const parent = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-bot-share-image-"));
  const home = path.join(parent, "home");
  const outside = path.join(parent, "outside");
  try {
    await Promise.all([fs.mkdir(home), fs.mkdir(outside)]);
    await Promise.all([
      fs.writeFile(path.join(home, "inside.png"), PNG),
      fs.writeFile(path.join(outside, "outside.png"), PNG),
    ]);
    const identity = await fs.stat(home, { bigint: true });
    let shares = 0;
    const tool = createShareImageTool({
      workspaceRoot: home,
      expectedWorkspaceIdentity: {
        device: identity.dev.toString(),
        inode: identity.ino.toString(),
      },
      scopeToWorkspace: true,
      share: () => {
        shares += 1;
      },
    });
    await tool.execute("inside", { path: "inside.png" });
    assert.equal(shares, 1);
    await assert.rejects(
      tool.execute("outside", { path: path.join(outside, "outside.png") }),
      /must come from this Bot's folder/u,
    );
    await fs.symlink(path.join(outside, "outside.png"), path.join(home, "linked.png"));
    await assert.rejects(
      tool.execute("linked", { path: "linked.png" }),
      /must come from this Bot's folder/u,
    );
    assert.equal(shares, 1);
  } finally {
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test("Bot share_image rejects a managed-home replacement", async () => {
  const parent = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-bot-share-image-swap-"));
  const home = path.join(parent, "home");
  try {
    await fs.mkdir(home);
    const identity = await fs.stat(home, { bigint: true });
    const tool = createShareImageTool({
      workspaceRoot: home,
      expectedWorkspaceIdentity: {
        device: identity.dev.toString(),
        inode: identity.ino.toString(),
      },
      scopeToWorkspace: true,
      share: () => assert.fail("replacement image must not be shared"),
    });
    await fs.rename(home, path.join(parent, "previous"));
    await fs.mkdir(home);
    await fs.writeFile(path.join(home, "replacement.png"), PNG);
    await assert.rejects(
      tool.execute("replacement", { path: "replacement.png" }),
      /authorized image folder changed/u,
    );
  } finally {
    await fs.rm(parent, { recursive: true, force: true });
  }
});

test(
  "share_image enforces timeout, Stop abort, background FD cleanup, and cross-owner fencing without firing share side effects",
  { timeout: 10_000 },
  async (t) => {
    const parent = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-bot-share-image-fence-"));
    const homeA = path.join(parent, "home-a");
    const homeB = path.join(parent, "home-b");
    await Promise.all([fs.mkdir(homeA), fs.mkdir(homeB)]);
    const fileA = path.join(await fs.realpath(homeA), "stalled.png");
    const fileB = path.join(await fs.realpath(homeB), "healthy.png");
    await Promise.all([fs.writeFile(fileA, PNG), fs.writeFile(fileB, PNG)]);

    const scope = new ForegroundReadOperations(4);
    const originalOpen = fsPromises.open;
    let sharesA = 0;
    let sharesB = 0;

    const toolA = createShareImageTool({
      workspaceRoot: homeA,
      scopeToWorkspace: true,
      ownerKey: "bot:a",
      foregroundReads: scope,
      readTimeoutMs: 40,
      share: () => {
        sharesA += 1;
      },
    });
    const toolB = createShareImageTool({
      workspaceRoot: homeB,
      scopeToWorkspace: true,
      ownerKey: "bot:b",
      foregroundReads: scope,
      readTimeoutMs: 5_000,
      share: () => {
        sharesB += 1;
      },
    });

    try {
      // 1. Timeout on stalled fs.open: rejects, does not share, fences bot:a, lets bot:b succeed, closes FD on settle.
      const entered = deferred();
      const release = deferred();
      const closed = deferred();
      let closes = 0;
      t.mock.method(fsPromises, "open", async (...args: Parameters<typeof originalOpen>) => {
        const openedPath = String(args[0]);
        const handle = await originalOpen(...args);
        if (openedPath === fileA || path.resolve(openedPath) === fileA) {
          const origClose = handle.close.bind(handle);
          handle.close = async () => {
            closes += 1;
            await origClose();
            closed.resolve();
          };
          entered.resolve();
          await release.promise;
        }
        return handle;
      });
      syncBuiltinESMExports();

      try {
        const callA = toolA.execute("timeout-a", { path: "stalled.png" });
        await entered.promise;
        await assert.rejects(callA, /Timed out reading image/u);
        assert.equal(sharesA, 0, "timed-out share_image must not invoke share");
        assert.equal(closes, 0);

        await assert.rejects(toolA.execute("retry-a", { path: "stalled.png" }), /still stalled/u);
        assert.equal(sharesA, 0);

        await toolB.execute("healthy-b", { path: "healthy.png" });
        assert.equal(sharesB, 1);

        release.resolve();
        await closed.promise;
        assert.equal(closes, 1);
        await new Promise<void>((resolve) => setImmediate(resolve));
      } finally {
        release.resolve();
        t.mock.restoreAll();
        syncBuiltinESMExports();
      }

      // 2. Stop abort during blocked handle.readFile settles immediately without sharing and closes FD in background.
      const readEntered = deferred();
      const readRelease = deferred();
      const readClosed = deferred();
      let readCloses = 0;
      t.mock.method(fsPromises, "open", async (...args: Parameters<typeof originalOpen>) => {
        const handle = await originalOpen(...args);
        const origReadFile = handle.readFile.bind(handle);
        const origClose = handle.close.bind(handle);
        handle.readFile = (async (...readArgs: Parameters<typeof origReadFile>) => {
          readEntered.resolve();
          await readRelease.promise;
          return Reflect.apply(origReadFile, handle, readArgs);
        }) as typeof handle.readFile;
        handle.close = async () => {
          readCloses += 1;
          await origClose();
          readClosed.resolve();
        };
        return handle;
      });
      syncBuiltinESMExports();

      const stop = new AbortController();
      try {
        const call = toolA.execute("abort-a", { path: "stalled.png" }, stop.signal);
        await readEntered.promise;
        stop.abort(new Error("Stop clicked"));
        await assert.rejects(call, /Stop clicked/u);
        assert.equal(sharesA, 0, "aborted share_image must not invoke share");
        assert.equal(readCloses, 0);

        await assert.rejects(
          toolA.execute("abort-retry-a", { path: "stalled.png" }),
          /still stalled/u,
        );

        readRelease.resolve();
        await readClosed.promise;
        assert.equal(readCloses, 1);
        await new Promise<void>((resolve) => setImmediate(resolve));
      } finally {
        readRelease.resolve();
        t.mock.restoreAll();
        syncBuiltinESMExports();
      }

      // Once recovered, bot:a can share normally.
      await toolA.execute("recovered-a", { path: "stalled.png" });
      assert.equal(sharesA, 1);
    } finally {
      t.mock.restoreAll();
      syncBuiltinESMExports();
      await fs.rm(parent, { recursive: true, force: true });
    }
  },
);
