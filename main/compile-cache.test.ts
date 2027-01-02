import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdir, mkdtemp, readdir, rm, utimes, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { promisify } from "node:util";
import {
  COMPILE_CACHE_DIR_NAME,
  COMPILE_CACHE_MAX_AGE_MS,
  enableAidenCompileCache,
  flushAidenCompileCache,
  formatCompileCacheDirArg,
  getActiveCompileCacheDir,
  isAppImageRuntime,
  parseCompileCacheDirArg,
  pruneStaleCompileCacheDirs,
  resetActiveCompileCacheDirForTests,
  resolveCompileCacheDir,
  withCompileCacheEnv,
} from "./compile-cache.js";

const runFile = promisify(execFile);

test("enableAidenCompileCache activates under userDataPath/compile-cache and records active dir", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-compile-cache-activate-"));
  t.after(async () => {
    resetActiveCompileCacheDirForTests();
    await rm(root, { recursive: true, force: true });
  });
  resetActiveCompileCacheDirForTests();

  const expectedDir = resolveCompileCacheDir(root);
  assert.equal(expectedDir, path.join(root, COMPILE_CACHE_DIR_NAME));

  let requestedDir: string | undefined;
  const result = enableAidenCompileCache({
    userDataPath: root,
    env: {},
    prune: false,
    moduleApi: {
      enableCompileCache: (dir) => {
        requestedDir = typeof dir === "string" ? dir : dir?.directory;
        return { status: 1, directory: requestedDir };
      },
      getCompileCacheDir: () => path.join(expectedDir, "v22-active"),
    },
  });

  assert.equal(result.enabled, true);
  assert.equal(requestedDir, expectedDir);
  assert.equal(result.directory, expectedDir);
  assert.equal(result.engineDirectory, path.join(expectedDir, "v22-active"));
  assert.equal(getActiveCompileCacheDir({}), expectedDir);
});

test("enableAidenCompileCache skips activation under APPIMAGE", (t) => {
  t.after(() => resetActiveCompileCacheDirForTests());
  resetActiveCompileCacheDirForTests();

  let called = false;
  const env: NodeJS.ProcessEnv = { APPIMAGE: "/tmp/.mount_AidenXYZ/aiden.AppImage" };
  assert.equal(isAppImageRuntime(env), true);

  const result = enableAidenCompileCache({
    userDataPath: "/tmp/should-not-activate",
    env,
    moduleApi: {
      enableCompileCache: () => {
        called = true;
        return { status: 1, directory: "/tmp/should-not-activate/compile-cache" };
      },
    },
  });

  assert.equal(result.enabled, false);
  assert.equal(result.skippedReason, "appimage");
  assert.equal(called, false);
  assert.equal(getActiveCompileCacheDir(env), undefined);
});

test("pruneStaleCompileCacheDirs removes engine subdirs idle over 14 days while keeping active and recent dirs", async (t) => {
  const baseDir = await mkdtemp(path.join(os.tmpdir(), "aiden-compile-cache-prune-"));
  t.after(() => rm(baseDir, { recursive: true, force: true }));

  const now = Date.UTC(2026, 5, 20, 12, 0, 0);
  const staleTime = new Date(now - COMPILE_CACHE_MAX_AGE_MS - 60_000);
  const freshTime = new Date(now - COMPILE_CACHE_MAX_AGE_MS + 60_000);

  const staleDir = path.join(baseDir, "v22-stale-engine");
  const activeStaleDir = path.join(baseDir, "v22-active-engine");
  const freshDir = path.join(baseDir, "v22-fresh-engine");
  const strayFile = path.join(baseDir, "README.txt");

  await mkdir(staleDir, { recursive: true });
  await mkdir(activeStaleDir, { recursive: true });
  await mkdir(freshDir, { recursive: true });
  await writeFile(path.join(staleDir, "entry.cache"), "stale");
  await writeFile(strayFile, "keep");

  await utimes(staleDir, staleTime, staleTime);
  await utimes(activeStaleDir, staleTime, staleTime);
  await utimes(freshDir, freshTime, freshTime);
  await utimes(strayFile, staleTime, staleTime);

  const removed = await pruneStaleCompileCacheDirs(baseDir, {
    activeEngineDir: activeStaleDir,
    now,
  });

  assert.deepEqual(removed, ["v22-stale-engine"]);
  const remaining = (await readdir(baseDir)).sort();
  assert.deepEqual(remaining, ["README.txt", "v22-active-engine", "v22-fresh-engine"]);
});

test("enableAidenCompileCache and flushAidenCompileCache tolerate runtime and filesystem errors", async (t) => {
  t.after(() => resetActiveCompileCacheDirForTests());
  resetActiveCompileCacheDirForTests();

  const missingDirResult = enableAidenCompileCache({ userDataPath: "   ", env: {} });
  assert.equal(missingDirResult.enabled, false);
  assert.equal(missingDirResult.skippedReason, "missing-directory");

  const unsupportedResult = enableAidenCompileCache({
    directory: "/tmp/unused",
    env: {},
    moduleApi: {},
  });
  assert.equal(unsupportedResult.enabled, false);
  assert.equal(unsupportedResult.skippedReason, "unsupported");

  const errorResult = enableAidenCompileCache({
    directory: "/read-only/compile-cache",
    env: {},
    moduleApi: {
      enableCompileCache: () => {
        throw Object.assign(new Error("EROFS: read-only file system"), { code: "EROFS" });
      },
    },
  });
  assert.equal(errorResult.enabled, false);
  assert.equal(errorResult.skippedReason, "error");
  assert.equal(getActiveCompileCacheDir({}), undefined);

  assert.equal(flushAidenCompileCache({}), false);
  assert.equal(
    flushAidenCompileCache({
      flushCompileCache: () => {
        throw new Error("flush failed");
      },
    }),
    false,
  );
  let flushed = false;
  assert.equal(
    flushAidenCompileCache({
      flushCompileCache: () => {
        flushed = true;
      },
    }),
    true,
  );
  assert.equal(flushed, true);

  const missingPrune = await pruneStaleCompileCacheDirs(
    path.join(os.tmpdir(), "aiden-compile-cache-nonexistent-dir-does-not-exist"),
  );
  assert.deepEqual(missingPrune, []);
});

test("CLI arg formatting/parsing and worker env helper handle compile-cache propagation", (t) => {
  t.after(() => resetActiveCompileCacheDirForTests());
  resetActiveCompileCacheDirForTests("/tmp/aiden-profile/compile-cache");

  const arg = formatCompileCacheDirArg("/tmp/aiden-profile/compile-cache");
  assert.equal(arg, "--aiden-compile-cache-dir=/tmp/aiden-profile/compile-cache");
  assert.equal(
    parseCompileCacheDirArg(["node", "worker.js", "--aiden-inference-owner=abc", arg]),
    "/tmp/aiden-profile/compile-cache",
  );
  assert.equal(
    parseCompileCacheDirArg(["node", "worker.js", "--aiden-compile-cache-dir="]),
    undefined,
  );

  const workerEnv = withCompileCacheEnv({ PATH: "/usr/bin" });
  assert.deepEqual(workerEnv, {
    PATH: "/usr/bin",
    NODE_COMPILE_CACHE: "/tmp/aiden-profile/compile-cache",
  });

  // Respects explicit NODE_COMPILE_CACHE already present in base env.
  const overridden = withCompileCacheEnv({ NODE_COMPILE_CACHE: "/custom/cache" });
  assert.equal(overridden.NODE_COMPILE_CACHE, "/custom/cache");

  // Does not propagate under APPIMAGE.
  const appImageEnv = withCompileCacheEnv({ APPIMAGE: "/tmp/app.AppImage" });
  assert.equal(appImageEnv.NODE_COMPILE_CACHE, undefined);
});

test("real Node 22 process activates and flushes V8 compile cache into userDataPath/compile-cache", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-compile-cache-real-"));
  t.after(() => rm(root, { recursive: true, force: true }));

  const helperPath = fileURLToPath(new URL("./compile-cache.ts", import.meta.url));
  const fixturePath = path.join(root, "sample.mjs");
  await writeFile(fixturePath, "export const answer = 42;\n");

  const script = `
    import { enableAidenCompileCache, flushAidenCompileCache } from ${JSON.stringify(pathToFileURL(helperPath).href)};
    const res = enableAidenCompileCache({ userDataPath: ${JSON.stringify(root)}, prune: false });
    const mod = await import(${JSON.stringify(pathToFileURL(fixturePath).href)});
    const flushed = flushAidenCompileCache();
    process.stdout.write(JSON.stringify({ enabled: res.enabled, directory: res.directory, engineDirectory: res.engineDirectory, answer: mod.answer, flushed }));
  `;

  const { stdout } = await runFile(
    process.execPath,
    ["--import", "tsx", "--input-type=module", "-e", script],
    {
      env: { ...process.env, APPIMAGE: "", NODE_COMPILE_CACHE: "" },
    },
  );
  const parsed = JSON.parse(stdout) as {
    enabled: boolean;
    directory?: string;
    engineDirectory?: string;
    answer: number;
    flushed: boolean;
  };
  assert.equal(parsed.enabled, true);
  assert.equal(parsed.directory, resolveCompileCacheDir(root));
  assert.ok(parsed.engineDirectory?.startsWith(resolveCompileCacheDir(root)));
  assert.equal(parsed.answer, 42);
  assert.equal(parsed.flushed, true);

  const entries = await readdir(resolveCompileCacheDir(root));
  assert.ok(entries.length >= 1, "expected Node compile cache engine subdirectory to be created");
});
