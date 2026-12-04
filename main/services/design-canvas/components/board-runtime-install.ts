// Consented `<userData>/design-board-runtime/<lockHash>/` runtime spec reader,
// readiness verifier, waiter-isolated installer, and safe no-follow pruner
// (design mode v2 Phase 6b, S420, S422–S424, M3, M4, M5, OQ2, S8, m-r2-3, n-r2-2, n-r2-4).

import { spawn } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import {
  access,
  lstat,
  mkdir,
  readdir,
  readFile,
  realpath,
  rename,
  rm,
  symlink,
  writeFile,
} from "node:fs/promises";
import path from "node:path";
import type { DesignAppProblem } from "../../../../renderer/shared/design-app.js";
import { isPathInside } from "../../../shared/path-containment.js";
import { writeJsonAtomic } from "../../durable-fs.js";
import { lastLines } from "../app-server/app-launch-core.js";

export const BUNDLED_RUNTIME_INSTALL_COMMAND = "npm ci --ignore-scripts --no-audit --no-fund";
export const BUNDLED_RUNTIME_INSTALL_TIMEOUT_MS = 5 * 60_000;
export const BUNDLED_RUNTIME_STALE_TMP_AGE_MS = 60 * 60_000;
const STAMP_FILE = ".aiden-runtime-complete.json";
const RUNNER_PKG_MAX_BYTES = 1024 * 1024;
const RUNNER_LOCK_MAX_BYTES = 4 * 1024 * 1024;
const STAMP_MAX_BYTES = 64 * 1024;
const EXACT_SEMVER_RE = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/u;
const TAIL_LINES = 20;
const TAIL_CHARS = 2_000;
const KILL_GRACE_MS = 2_000;

export interface BundledRunnerSpec {
  lockHash: string;
  packages: Array<{ name: string; version: string }>;
  viteVersion: string;
  pluginReactVersion: string;
  enginesNode?: string;
  files: {
    packageJson: string;
    packageLockJson: string;
    npmrc: string;
  };
  shimsDir: string;
}

export type BundledRuntimeReadyResult =
  | {
      ready: true;
      viteEntry: string;
      reactPluginEntry: string;
      nodeModulesDir: string;
    }
  | { ready: false };

export type BundledRuntimeInstallResult =
  | {
      ok: true;
      runtimeDir: string;
      viteEntry: string;
      reactPluginEntry: string;
      nodeModulesDir: string;
    }
  | ({ ok: false } & DesignAppProblem);

/** Resolves the bundled runner resource directory (`resources/design-board-runner/`). */
export function designBoardRunnerDir(runtime: {
  isPackaged: boolean;
  resourcesPath: string;
  appPath: string;
}): string {
  return runtime.isPackaged
    ? path.join(runtime.resourcesPath, "design-board-runner")
    : path.join(runtime.appPath, "resources", "design-board-runner");
}

/**
 * E2E-only pre-installed `node_modules` override for bundled runtime tests.
 * Unconditionally ignored in packaged builds (M3).
 */
export function e2eDesignBoardNodeModules(runtime: {
  isPackaged: boolean;
  env: NodeJS.ProcessEnv;
}): string | undefined {
  if (runtime.isPackaged) return undefined;
  const raw = runtime.env.AIDEN_E2E_DESIGN_BOARD_NODE_MODULES?.trim();
  if (!raw || !path.isAbsolute(raw)) return undefined;
  return raw;
}

export function bundledRuntimeRoot(userDataDir: string): string {
  return path.join(userDataDir, "design-board-runtime");
}

export function bundledRuntimeDir(
  userDataDir: string,
  lockHash: string,
  options: { e2e?: boolean } = {},
): string {
  return path.join(bundledRuntimeRoot(userDataDir), options.e2e ? `${lockHash}-e2e` : lockHash);
}

async function readRegularFileBounded(filePath: string, maxBytes: number): Promise<string> {
  const info = await lstat(filePath);
  if (!info.isFile() || info.isSymbolicLink() || info.size > maxBytes) {
    throw new Error(`Invalid bundled runner file: ${path.basename(filePath)}`);
  }
  const content = await readFile(filePath, "utf8");
  if (Buffer.byteLength(content, "utf8") > maxBytes) {
    throw new Error(`Bundled runner file exceeds size cap: ${path.basename(filePath)}`);
  }
  return content;
}

function hasIgnoreScriptsTrue(npmrc: string): boolean {
  for (const rawLine of npmrc.split(/\r?\n/u)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#") || line.startsWith(";")) continue;
    if (/^ignore-scripts\s*=\s*true$/u.test(line)) return true;
  }
  return false;
}

/**
 * Reads and validates `resources/design-board-runner/` (manifest, lockfile, `.npmrc`,
 * exact pins without React, `engines.node` from `package-lock.json`, and `shims/next`).
 */
export async function readBundledRunnerSpec(runnerDir: string): Promise<BundledRunnerSpec> {
  const pkgRaw = await readRegularFileBounded(
    path.join(runnerDir, "package.json"),
    RUNNER_PKG_MAX_BYTES,
  );
  const lockRaw = await readRegularFileBounded(
    path.join(runnerDir, "package-lock.json"),
    RUNNER_LOCK_MAX_BYTES,
  );
  const npmrcRaw = await readRegularFileBounded(
    path.join(runnerDir, ".npmrc"),
    RUNNER_PKG_MAX_BYTES,
  );

  if (!hasIgnoreScriptsTrue(npmrcRaw)) {
    throw new Error("Bundled runner .npmrc is missing ignore-scripts=true.");
  }

  const pkg = JSON.parse(pkgRaw) as Record<string, unknown>;
  if (pkg.name !== "aiden-design-board-runner") {
    throw new Error("Bundled runner package.json has unexpected name.");
  }
  const aidenMeta = pkg.aiden as Record<string, unknown> | undefined;
  if (!aidenMeta || aidenMeta.designBoardRunner !== 1) {
    throw new Error("Bundled runner package.json is missing aiden.designBoardRunner marker.");
  }

  for (const section of [
    "dependencies",
    "devDependencies",
    "optionalDependencies",
    "peerDependencies",
  ] as const) {
    const bag = pkg[section];
    if (bag && typeof bag === "object") {
      if ("react" in bag || "react-dom" in bag) {
        throw new Error(
          `Bundled runner package.json must not declare react or react-dom in ${section}.`,
        );
      }
    }
  }

  const deps = pkg.dependencies as Record<string, unknown> | undefined;
  const viteVersion = typeof deps?.vite === "string" ? deps.vite : "";
  const pluginReactVersion =
    typeof deps?.["@vitejs/plugin-react"] === "string" ? deps["@vitejs/plugin-react"] : "";
  if (!EXACT_SEMVER_RE.test(viteVersion) || !EXACT_SEMVER_RE.test(pluginReactVersion)) {
    throw new Error(
      "Bundled runner package.json must pin exact vite and @vitejs/plugin-react versions.",
    );
  }

  const lock = JSON.parse(lockRaw) as {
    packages?: Record<string, { version?: unknown; engines?: { node?: unknown } }>;
  };
  const viteLockEntry = lock.packages?.["node_modules/vite"];
  const enginesNode =
    typeof viteLockEntry?.engines?.node === "string" && viteLockEntry.engines.node.trim()
      ? viteLockEntry.engines.node.trim()
      : undefined;

  const shimsDir = path.join(runnerDir, "shims", "next");
  const shimsInfo = await lstat(shimsDir);
  if (!shimsInfo.isDirectory() || shimsInfo.isSymbolicLink()) {
    throw new Error("Bundled runner shims/next directory is missing.");
  }

  const lockHash = createHash("sha256")
    .update(pkgRaw)
    .update("\0")
    .update(lockRaw)
    .update("\0")
    .update(npmrcRaw)
    .digest("hex")
    .slice(0, 16);

  return {
    lockHash,
    packages: [
      { name: "vite", version: viteVersion },
      { name: "@vitejs/plugin-react", version: pluginReactVersion },
    ],
    viteVersion,
    pluginReactVersion,
    ...(enginesNode ? { enginesNode } : {}),
    files: {
      packageJson: pkgRaw,
      packageLockJson: lockRaw,
      npmrc: npmrcRaw,
    },
    shimsDir,
  };
}

async function resolvePackageEntry(
  pkgDir: string,
  pkgJson: Record<string, unknown>,
  fallbacks: readonly string[],
): Promise<string | null> {
  const candidates: string[] = [];
  const exportsField = pkgJson.exports as Record<string, unknown> | undefined;
  const rootExp =
    exportsField && typeof exportsField === "object"
      ? (exportsField["."] as Record<string, unknown> | string | undefined)
      : undefined;
  if (typeof rootExp === "string") {
    candidates.push(rootExp);
  } else if (rootExp && typeof rootExp === "object") {
    if (typeof rootExp.import === "string") candidates.push(rootExp.import);
    if (typeof rootExp.default === "string") candidates.push(rootExp.default);
  }
  if (typeof pkgJson.module === "string") candidates.push(pkgJson.module);
  if (typeof pkgJson.main === "string") candidates.push(pkgJson.main);
  candidates.push(...fallbacks);

  for (const rel of candidates) {
    const abs = path.resolve(pkgDir, rel);
    if (!isPathInside(pkgDir, abs)) continue;
    try {
      await access(abs);
      return abs;
    } catch {
      // try next
    }
  }
  return null;
}

/**
 * Verifies a bundled runtime directory is stamped, matches the exact Vite &
 * `@vitejs/plugin-react` pins, and (in packaged builds) uses real non-symlinked
 * npm-installed modules strictly confined inside `runtimeDir` (M3, S8).
 */
export async function isBundledRuntimeReady(
  runtimeDir: string,
  spec: Pick<BundledRunnerSpec, "lockHash" | "viteVersion" | "pluginReactVersion">,
  options: { isPackaged: boolean },
): Promise<BundledRuntimeReadyResult> {
  try {
    const dirStat = await lstat(runtimeDir);
    if (!dirStat.isDirectory() || dirStat.isSymbolicLink()) return { ready: false };

    const stampRaw = await readRegularFileBounded(
      path.join(runtimeDir, STAMP_FILE),
      STAMP_MAX_BYTES,
    );
    const stamp = JSON.parse(stampRaw) as {
      version?: unknown;
      lockHash?: unknown;
      source?: unknown;
    };
    if (stamp.version !== 1 || stamp.lockHash !== spec.lockHash) return { ready: false };
    if (stamp.source !== "npm" && stamp.source !== "e2e") return { ready: false };
    if (options.isPackaged && stamp.source !== "npm") return { ready: false };

    const nodeModulesDir = path.join(runtimeDir, "node_modules");
    const nmStat = await lstat(nodeModulesDir);
    if (options.isPackaged) {
      if (!nmStat.isDirectory() || nmStat.isSymbolicLink()) return { ready: false };
    } else if (!nmStat.isDirectory() && !nmStat.isSymbolicLink()) {
      return { ready: false };
    }

    const vitePkgPath = path.join(nodeModulesDir, "vite", "package.json");
    const pluginPkgPath = path.join(nodeModulesDir, "@vitejs", "plugin-react", "package.json");
    const vitePkg = JSON.parse(await readFile(vitePkgPath, "utf8")) as Record<string, unknown>;
    const pluginPkg = JSON.parse(await readFile(pluginPkgPath, "utf8")) as Record<string, unknown>;
    if (vitePkg.version !== spec.viteVersion || pluginPkg.version !== spec.pluginReactVersion) {
      return { ready: false };
    }

    const vitePkgDir = await realpath(path.dirname(vitePkgPath));
    const pluginPkgDir = await realpath(path.dirname(pluginPkgPath));
    const viteEntry = await resolvePackageEntry(vitePkgDir, vitePkg, [
      "dist/node/index.js",
      "dist/node/index.cjs",
    ]);
    const reactPluginEntry = await resolvePackageEntry(pluginPkgDir, pluginPkg, [
      "dist/index.js",
      "dist/index.mjs",
    ]);
    if (!viteEntry || !reactPluginEntry) return { ready: false };

    if (options.isPackaged) {
      const runtimeReal = await realpath(runtimeDir);
      const viteEntryReal = await realpath(viteEntry);
      const reactPluginReal = await realpath(reactPluginEntry);
      if (
        !isPathInside(runtimeReal, viteEntryReal) ||
        !isPathInside(runtimeReal, reactPluginReal)
      ) {
        return { ready: false };
      }
    }

    return {
      ready: true,
      viteEntry,
      reactPluginEntry,
      nodeModulesDir,
    };
  } catch {
    return { ready: false };
  }
}

function isPidDead(pid: number): boolean {
  if (!Number.isInteger(pid) || pid <= 0) return true;
  try {
    process.kill(pid, 0);
    return false;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ESRCH";
  }
}

const RUNTIME_DIR_RE = /^([0-9a-f]{16})(-e2e)?$/u;
const TMP_ATTEMPT_RE = /^\.tmp-[0-9a-f]{16}-(\d+)-[0-9a-f-]{36}$/u;
const TMP_STALE_OR_PRUNE_RE = /^\.tmp-(?:stale|prune)-[0-9a-f-]{36}$/u;

/**
 * Best-effort safe no-follow post-stamp pruner (M5, OQ2, n-r2-2, n-r2-4).
 * Never runs on startup/discovery/onboarding; only invoked after a new
 * `<lockHash>` S8 stamp succeeds and re-verifies.
 */
export async function pruneBundledBoardRuntimes(input: {
  userDataDir: string;
  keepDirName: string;
  getInUseHashes?: () => ReadonlySet<string>;
  now?: () => number;
  staleTmpAgeMs?: number;
  isPidDead?: (pid: number) => boolean;
}): Promise<void> {
  const now = input.now ?? Date.now;
  const staleAgeMs = input.staleTmpAgeMs ?? BUNDLED_RUNTIME_STALE_TMP_AGE_MS;
  const checkPidDead = input.isPidDead ?? isPidDead;
  const runtimeRoot = bundledRuntimeRoot(input.userDataDir);

  let rootStat;
  try {
    rootStat = await lstat(runtimeRoot);
  } catch {
    return;
  }
  if (!rootStat.isDirectory() || rootStat.isSymbolicLink()) return;

  let names: string[];
  try {
    names = await readdir(runtimeRoot);
  } catch {
    return;
  }

  // Evaluate in-use hashes at prune time (n-r2-4), never from a stale start-time snapshot.
  const inUseHashes = input.getInUseHashes ? input.getInUseHashes() : new Set<string>();

  for (const name of names) {
    if (name === input.keepDirName) continue;
    const entryPath = path.join(runtimeRoot, name);
    let entryStat;
    try {
      entryStat = await lstat(entryPath);
    } catch {
      continue;
    }
    if (entryStat.isSymbolicLink() || !entryStat.isDirectory()) continue;

    const runtimeMatch = RUNTIME_DIR_RE.exec(name);
    if (runtimeMatch) {
      const hash = runtimeMatch[1]!;
      if (inUseHashes.has(hash)) continue;
      const pruneTarget = path.join(runtimeRoot, `.tmp-prune-${randomUUID()}`);
      try {
        await rename(entryPath, pruneTarget);
      } catch {
        continue;
      }
      await rm(pruneTarget, { recursive: true, force: true }).catch(() => undefined);
      continue;
    }

    const tmpAttemptMatch = TMP_ATTEMPT_RE.exec(name);
    if (tmpAttemptMatch) {
      const pid = Number(tmpAttemptMatch[1]);
      if (now() - entryStat.mtimeMs > staleAgeMs && checkPidDead(pid)) {
        await rm(entryPath, { recursive: true, force: true }).catch(() => undefined);
      }
      continue;
    }

    if (TMP_STALE_OR_PRUNE_RE.test(name)) {
      if (now() - entryStat.mtimeMs > staleAgeMs) {
        await rm(entryPath, { recursive: true, force: true }).catch(() => undefined);
      }
    }
  }
}

function killProcessGroup(pid: number | undefined, signal: NodeJS.Signals): void {
  if (!pid || pid <= 0) return;
  try {
    process.kill(-pid, signal);
  } catch {
    try {
      process.kill(pid, signal);
    } catch {
      // already exited
    }
  }
}

export type BundledNpmRunner = (input: {
  npm: string;
  cwd: string;
  env: NodeJS.ProcessEnv;
  signal: AbortSignal;
  timeoutMs: number;
}) => Promise<
  | { ok: true }
  | { ok: false; problem: "interrupted" }
  | { ok: false; problem: "install-timeout" }
  | { ok: false; problem: "install-failed"; exitCode: number | null; tail: string }
>;

export const defaultRunBundledNpmCi: BundledNpmRunner = ({ npm, cwd, env, signal, timeoutMs }) => {
  return new Promise((resolve) => {
    if (signal.aborted) {
      resolve({ ok: false, problem: "interrupted" });
      return;
    }

    let settled = false;
    let timedOut = false;
    let output = "";
    let killTimer: ReturnType<typeof setTimeout> | undefined;
    let timeoutTimer: ReturnType<typeof setTimeout> | undefined;

    const child = spawn(npm, ["ci", "--ignore-scripts", "--no-audit", "--no-fund"], {
      cwd,
      env,
      detached: true,
      stdio: ["ignore", "pipe", "pipe"],
    });

    const appendOutput = (chunk: Buffer) => {
      output += chunk.toString("utf8");
      if (output.length > 64 * 1024) {
        output = output.slice(-32 * 1024);
      }
    };
    child.stdout?.on("data", appendOutput);
    child.stderr?.on("data", appendOutput);

    const terminate = () => {
      killProcessGroup(child.pid, "SIGTERM");
      if (!killTimer) {
        killTimer = setTimeout(() => killProcessGroup(child.pid, "SIGKILL"), KILL_GRACE_MS);
        killTimer.unref?.();
      }
    };

    const onAbort = () => {
      terminate();
    };
    signal.addEventListener("abort", onAbort, { once: true });

    timeoutTimer = setTimeout(() => {
      timedOut = true;
      terminate();
    }, timeoutMs);
    timeoutTimer.unref?.();

    const finish = (
      result:
        | { ok: true }
        | { ok: false; problem: "interrupted" }
        | { ok: false; problem: "install-timeout" }
        | { ok: false; problem: "install-failed"; exitCode: number | null; tail: string },
    ) => {
      if (settled) return;
      settled = true;
      if (timeoutTimer) clearTimeout(timeoutTimer);
      if (killTimer) clearTimeout(killTimer);
      signal.removeEventListener("abort", onAbort);
      resolve(result);
    };

    child.on("error", (err) => {
      if (signal.aborted) {
        finish({ ok: false, problem: "interrupted" });
        return;
      }
      finish({
        ok: false,
        problem: "install-failed",
        exitCode: null,
        tail: lastLines(String(err?.message ?? err), TAIL_LINES, TAIL_CHARS),
      });
    });

    child.on("close", (code) => {
      if (signal.aborted) {
        finish({ ok: false, problem: "interrupted" });
        return;
      }
      if (timedOut) {
        finish({ ok: false, problem: "install-timeout" });
        return;
      }
      if (code === 0) {
        finish({ ok: true });
        return;
      }
      finish({
        ok: false,
        problem: "install-failed",
        exitCode: code,
        tail: lastLines(output, TAIL_LINES, TAIL_CHARS),
      });
    });
  });
};

type SharedInstall = {
  promise: Promise<BundledRuntimeInstallResult>;
  controller: AbortController;
  waiters: number;
};

const inFlightInstalls = new Map<string, SharedInstall>();

function untilAborted(
  promise: Promise<BundledRuntimeInstallResult>,
  signal: AbortSignal | undefined,
): Promise<BundledRuntimeInstallResult> {
  if (!signal) return promise;
  if (signal.aborted) return Promise.resolve({ ok: false, problem: "interrupted" });
  return new Promise((resolve) => {
    let settled = false;
    const done = (value: BundledRuntimeInstallResult) => {
      if (settled) return;
      settled = true;
      signal.removeEventListener("abort", onAbort);
      resolve(value);
    };
    const onAbort = () => done({ ok: false, problem: "interrupted" });
    signal.addEventListener("abort", onAbort, { once: true });
    promise.then(
      (result) => done(result),
      (err) =>
        done({
          ok: false,
          problem: "install-failed",
          exitCode: null,
          tail: lastLines(String((err as Error)?.message ?? err), TAIL_LINES, TAIL_CHARS),
        }),
    );
  });
}

/** Aborts every in-flight bundled runtime install (wired to dispose / stopAll / will-quit, M4). */
export function cancelAllRuntimeInstalls(): void {
  const active = [...inFlightInstalls.values()];
  inFlightInstalls.clear();
  for (const shared of active) {
    shared.controller.abort();
  }
}

export interface InstallBundledBoardRuntimeInput {
  userDataDir: string;
  spec: BundledRunnerSpec;
  isPackaged: boolean;
  npm?: string;
  env: NodeJS.ProcessEnv;
  e2eNodeModules?: string;
  signal?: AbortSignal;
  getInUseHashes?: () => ReadonlySet<string>;
  now?: () => number;
  timeoutMs?: number;
  staleTmpAgeMs?: number;
  runNpmCi?: BundledNpmRunner;
  /** Test hook: await post-stamp pruning before resolving (defaults to detached non-blocking). */
  awaitPruneForTest?: boolean;
  /** Test hook: invoked deterministically after the shared install settles and tempDir cleanup completes. */
  onSettledForTest?: () => void;
}

/**
 * Installs `<userData>/design-board-runtime/<lockHash>/` (or `<lockHash>-e2e`
 * in unpackaged E2E runs) with waiter-isolated ref-counted cancellation,
 * atomic rename, post-rename S8 stamp, and safe detached post-stamp pruning.
 */
export async function installBundledBoardRuntime(
  input: InstallBundledBoardRuntimeInput,
): Promise<BundledRuntimeInstallResult> {
  if (input.signal?.aborted) {
    return { ok: false, problem: "interrupted" };
  }

  const effectiveE2e = !input.isPackaged && input.e2eNodeModules ? input.e2eNodeModules : undefined;
  const dirName = effectiveE2e ? `${input.spec.lockHash}-e2e` : input.spec.lockHash;
  const key = `${path.resolve(input.userDataDir)}\0${dirName}`;

  let shared = inFlightInstalls.get(key);
  if (!shared) {
    const controller = new AbortController();
    const runInstall = async (): Promise<BundledRuntimeInstallResult> => {
      const now = input.now ?? Date.now;
      const timeoutMs = input.timeoutMs ?? BUNDLED_RUNTIME_INSTALL_TIMEOUT_MS;
      const runtimeRoot = bundledRuntimeRoot(input.userDataDir);
      const finalDir = path.join(runtimeRoot, dirName);

      // Step 1 (M5): refuse symlinked or non-directory runtimeRoot.
      try {
        const rootStat = await lstat(runtimeRoot);
        if (!rootStat.isDirectory() || rootStat.isSymbolicLink()) {
          return {
            ok: false,
            problem: "install-failed",
            exitCode: null,
            tail: "Runtime folder is not a regular directory.",
          };
        }
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
          return {
            ok: false,
            problem: "install-failed",
            exitCode: null,
            tail: lastLines(String((error as Error)?.message ?? error), TAIL_LINES, TAIL_CHARS),
          };
        }
      }

      // Step 2: fast-path if already stamped & valid.
      const existing = await isBundledRuntimeReady(finalDir, input.spec, {
        isPackaged: input.isPackaged,
      });
      if (existing.ready) {
        return {
          ok: true,
          runtimeDir: finalDir,
          viteEntry: existing.viteEntry,
          reactPluginEntry: existing.reactPluginEntry,
          nodeModulesDir: existing.nodeModulesDir,
        };
      }

      if (controller.signal.aborted) return { ok: false, problem: "interrupted" };

      await mkdir(runtimeRoot, { recursive: true, mode: 0o700 });
      const tempDir = path.join(
        runtimeRoot,
        `.tmp-${input.spec.lockHash}-${process.pid}-${randomUUID()}`,
      );
      await mkdir(tempDir, { recursive: true, mode: 0o700 });

      try {
        // Step 4: materialize manifest, lockfile, and .npmrc inside tempDir.
        await writeFile(path.join(tempDir, "package.json"), input.spec.files.packageJson, {
          mode: 0o600,
        });
        await writeFile(path.join(tempDir, "package-lock.json"), input.spec.files.packageLockJson, {
          mode: 0o600,
        });
        await writeFile(path.join(tempDir, ".npmrc"), input.spec.files.npmrc, { mode: 0o600 });

        let stampSource: "npm" | "e2e";
        if (effectiveE2e) {
          stampSource = "e2e";
          await symlink(effectiveE2e, path.join(tempDir, "node_modules"));
        } else {
          stampSource = "npm";
          if (!input.npm) {
            return { ok: false, problem: "manager-missing", manager: "npm" };
          }
          const npmRunner = input.runNpmCi ?? defaultRunBundledNpmCi;
          const runResult = await npmRunner({
            npm: input.npm,
            cwd: tempDir,
            env: input.env,
            signal: controller.signal,
            timeoutMs,
          });
          if (!runResult.ok) {
            return runResult;
          }
        }

        if (controller.signal.aborted) return { ok: false, problem: "interrupted" };

        // Step 6: atomic rename tempDir -> finalDir with race/stale-dir handling (M5).
        let reusedExisting = false;
        try {
          await rename(tempDir, finalDir);
        } catch (renameErr) {
          const code = (renameErr as NodeJS.ErrnoException).code;
          if (code === "EEXIST" || code === "ENOTEMPTY" || code === "EPERM" || code === "EISDIR") {
            const racedReady = await isBundledRuntimeReady(finalDir, input.spec, {
              isPackaged: input.isPackaged,
            });
            if (racedReady.ready) {
              reusedExisting = true;
            } else {
              let finalStat;
              try {
                finalStat = await lstat(finalDir);
              } catch {
                finalStat = null;
              }
              if (
                finalStat &&
                finalStat.isDirectory() &&
                !finalStat.isSymbolicLink() &&
                now() - finalStat.mtimeMs > timeoutMs
              ) {
                const staleAside = path.join(runtimeRoot, `.tmp-stale-${randomUUID()}`);
                await rename(finalDir, staleAside);
                await rename(tempDir, finalDir);
                await rm(staleAside, { recursive: true, force: true }).catch(() => undefined);
              } else {
                return {
                  ok: false,
                  problem: "install-failed",
                  exitCode: null,
                  tail: "Runtime folder already exists and is not ready.",
                };
              }
            }
          } else {
            throw renameErr;
          }
        }

        // Step 7 (S8): write completion stamp strictly AFTER rename succeeds.
        if (!reusedExisting) {
          await writeJsonAtomic(
            path.join(finalDir, STAMP_FILE),
            {
              version: 1,
              lockHash: input.spec.lockHash,
              source: stampSource,
              viteVersion: input.spec.viteVersion,
              pluginReactVersion: input.spec.pluginReactVersion,
              installedAt: now(),
            },
            { mode: 0o600, space: 2 },
          );
        }

        // Step 8: re-verify installed runtime before returning ready.
        const verified = await isBundledRuntimeReady(finalDir, input.spec, {
          isPackaged: input.isPackaged,
        });
        if (!verified.ready) {
          return {
            ok: false,
            problem: "install-failed",
            exitCode: null,
            tail: "Installed component board runtime failed verification.",
          };
        }

        // Step 10 (M5, OQ2, m-r2-3): detached non-blocking post-stamp prune (not tied to controller.signal).
        const prunePromise = pruneBundledBoardRuntimes({
          userDataDir: input.userDataDir,
          keepDirName: dirName,
          ...(input.getInUseHashes ? { getInUseHashes: input.getInUseHashes } : {}),
          now,
          ...(input.staleTmpAgeMs !== undefined ? { staleTmpAgeMs: input.staleTmpAgeMs } : {}),
        }).catch(() => undefined);

        if (input.awaitPruneForTest) {
          await prunePromise;
        }

        return {
          ok: true,
          runtimeDir: finalDir,
          viteEntry: verified.viteEntry,
          reactPluginEntry: verified.reactPluginEntry,
          nodeModulesDir: verified.nodeModulesDir,
        };
      } finally {
        // Step 9: always clean up tempDir if it was not renamed into finalDir.
        await rm(tempDir, { recursive: true, force: true }).catch(() => undefined);
      }
    };

    const entry: SharedInstall = {
      controller,
      waiters: 0,
      promise: Promise.resolve({ ok: false, problem: "interrupted" }),
    };
    entry.promise = runInstall().finally(() => {
      // m-r2-3: delete entry on settle (identity-checked) so failures never linger.
      if (inFlightInstalls.get(key) === entry) {
        inFlightInstalls.delete(key);
      }
      input.onSettledForTest?.();
    });
    inFlightInstalls.set(key, entry);
    shared = entry;
  }

  shared.waiters += 1;
  try {
    return await untilAborted(shared.promise, input.signal);
  } finally {
    shared.waiters -= 1;
    if (shared.waiters === 0) {
      // m-r2-3: delete entry immediately when last waiter leaves before triggering abort.
      if (inFlightInstalls.get(key) === shared) {
        inFlightInstalls.delete(key);
      }
      shared.controller.abort();
    }
  }
}
