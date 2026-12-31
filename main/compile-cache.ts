import { readdir, rm, stat } from "node:fs/promises";
import * as nodeModule from "node:module";
import path from "node:path";

export const COMPILE_CACHE_DIR_NAME = "compile-cache";
export const COMPILE_CACHE_ARG_PREFIX = "--aiden-compile-cache-dir=";
export const COMPILE_CACHE_MAX_AGE_MS = 14 * 24 * 60 * 60 * 1000;

export interface CompileCacheModuleApi {
  enableCompileCache?: typeof nodeModule.enableCompileCache;
  flushCompileCache?: typeof nodeModule.flushCompileCache;
  getCompileCacheDir?: typeof nodeModule.getCompileCacheDir;
  constants?: typeof nodeModule.constants;
}

export interface EnableCompileCacheOptions {
  /** Explicit compile-cache base directory. Takes precedence over `userDataPath`. */
  directory?: string;
  /** Profile user-data directory; resolves to `<userDataPath>/compile-cache`. */
  userDataPath?: string;
  /** Environment variables to inspect (defaults to `process.env`). */
  env?: NodeJS.ProcessEnv;
  /** Whether to asynchronously prune engine directories idle over `maxAgeMs` (default: `true`). */
  prune?: boolean;
  /** Idle age threshold in milliseconds before pruning an engine directory (default: 14 days). */
  maxAgeMs?: number;
  /** Current timestamp in milliseconds for deterministic pruning tests. */
  now?: number;
  /** Override `node:module` functions for unit tests. */
  moduleApi?: CompileCacheModuleApi;
}

export interface EnableCompileCacheResult {
  enabled: boolean;
  skippedReason?: "appimage" | "missing-directory" | "unsupported" | "error" | "disabled";
  directory?: string;
  engineDirectory?: string;
  prunePromise?: Promise<string[]>;
}

export interface PruneCompileCacheOptions {
  activeEngineDir?: string;
  maxAgeMs?: number;
  now?: number;
}

let activeCompileCacheBaseDir: string | undefined;

export function resolveCompileCacheDir(userDataPath: string): string {
  return path.join(userDataPath, COMPILE_CACHE_DIR_NAME);
}

export function formatCompileCacheDirArg(directory: string): string {
  return `${COMPILE_CACHE_ARG_PREFIX}${directory}`;
}

export function parseCompileCacheDirArg(
  argv: readonly string[] = process.argv,
): string | undefined {
  for (const arg of argv) {
    if (!arg.startsWith(COMPILE_CACHE_ARG_PREFIX)) continue;
    const value = arg.slice(COMPILE_CACHE_ARG_PREFIX.length).trim();
    if (value.length > 0) return value;
  }
  return undefined;
}

export function isAppImageRuntime(env: NodeJS.ProcessEnv = process.env): boolean {
  return typeof env.APPIMAGE === "string" && env.APPIMAGE.trim().length > 0;
}

/**
 * Returns the active compile-cache base directory configured for this process,
 * or `NODE_COMPILE_CACHE` when explicitly provided outside AppImage mounts.
 */
export function getActiveCompileCacheDir(env: NodeJS.ProcessEnv = process.env): string | undefined {
  if (isAppImageRuntime(env)) return undefined;
  if (activeCompileCacheBaseDir) return activeCompileCacheBaseDir;
  const fromEnv = env.NODE_COMPILE_CACHE?.trim();
  return fromEnv && fromEnv.length > 0 ? fromEnv : undefined;
}

/**
 * Returns a copy of `baseEnv` with `NODE_COMPILE_CACHE` populated when compile
 * caching is active for this process and `baseEnv` does not already set one.
 */
export function withCompileCacheEnv(
  baseEnv: NodeJS.ProcessEnv = process.env,
  compileCacheDir: string | undefined = getActiveCompileCacheDir(baseEnv),
): NodeJS.ProcessEnv {
  if (!compileCacheDir || baseEnv.NODE_COMPILE_CACHE) {
    return { ...baseEnv };
  }
  return {
    ...baseEnv,
    NODE_COMPILE_CACHE: compileCacheDir,
  };
}

/**
 * Asynchronously removes engine-versioned subdirectories under `baseDir` whose
 * last modification time exceeds `maxAgeMs` (default 14 days), skipping the
 * currently active engine directory and ignoring all filesystem errors.
 */
export async function pruneStaleCompileCacheDirs(
  baseDir: string,
  options: PruneCompileCacheOptions = {},
): Promise<string[]> {
  const maxAgeMs = options.maxAgeMs ?? COMPILE_CACHE_MAX_AGE_MS;
  const now = options.now ?? Date.now();
  const activeResolved = options.activeEngineDir
    ? path.resolve(options.activeEngineDir)
    : undefined;
  const removed: string[] = [];

  let entries;
  try {
    entries = await readdir(baseDir, { withFileTypes: true });
  } catch {
    return removed;
  }

  for (const entry of entries) {
    if (!entry.isDirectory()) continue;
    const candidatePath = path.join(baseDir, entry.name);
    if (activeResolved && path.resolve(candidatePath) === activeResolved) continue;
    try {
      const stats = await stat(candidatePath);
      if (now - stats.mtimeMs > maxAgeMs) {
        await rm(candidatePath, { recursive: true, force: true });
        removed.push(entry.name);
      }
    } catch {
      // Best-effort pruning: ignore read-only or concurrent-removal errors.
    }
  }

  return removed;
}

/**
 * Enables Node's V8 compile cache in a profile-scoped directory, skipping
 * ephemeral AppImage mounts and swallowing filesystem/runtime errors so
 * startup never fails.
 */
export function enableAidenCompileCache(
  options: EnableCompileCacheOptions = {},
): EnableCompileCacheResult {
  const env = options.env ?? process.env;
  if (isAppImageRuntime(env)) {
    return { enabled: false, skippedReason: "appimage" };
  }

  const rawDir =
    options.directory !== undefined
      ? options.directory.trim()
      : options.userDataPath !== undefined && options.userDataPath.trim().length > 0
        ? resolveCompileCacheDir(options.userDataPath.trim())
        : "";

  if (!rawDir) {
    return { enabled: false, skippedReason: "missing-directory" };
  }

  const api: CompileCacheModuleApi = options.moduleApi ?? nodeModule;
  if (typeof api.enableCompileCache !== "function") {
    return { enabled: false, skippedReason: "unsupported" };
  }

  try {
    const result = api.enableCompileCache(rawDir);
    const statuses = api.constants?.compileCacheStatus ?? nodeModule.constants?.compileCacheStatus;
    const enabledStatus = statuses?.ENABLED ?? 1;
    const alreadyEnabledStatus = statuses?.ALREADY_ENABLED ?? 2;
    const enabled = result.status === enabledStatus || result.status === alreadyEnabledStatus;
    if (!enabled) {
      return { enabled: false, skippedReason: "disabled" };
    }

    const baseDir = result.directory && result.directory.length > 0 ? result.directory : rawDir;
    activeCompileCacheBaseDir = baseDir;

    let engineDirectory: string | undefined;
    try {
      engineDirectory =
        typeof api.getCompileCacheDir === "function" ? api.getCompileCacheDir() : undefined;
    } catch {
      engineDirectory = undefined;
    }

    let prunePromise: Promise<string[]> | undefined;
    if (options.prune !== false) {
      prunePromise = pruneStaleCompileCacheDirs(baseDir, {
        activeEngineDir: engineDirectory,
        maxAgeMs: options.maxAgeMs,
        now: options.now,
      }).catch(() => []);
    }

    return {
      enabled: true,
      directory: baseDir,
      engineDirectory,
      prunePromise,
    };
  } catch {
    return { enabled: false, skippedReason: "error" };
  }
}

/**
 * Persists pending V8 bytecode cache entries to disk so forceful exits still
 * retain cached modules. Errors are ignored so startup/shutdown never fails.
 */
export function flushAidenCompileCache(moduleApi: CompileCacheModuleApi = nodeModule): boolean {
  if (typeof moduleApi.flushCompileCache !== "function") return false;
  try {
    moduleApi.flushCompileCache();
    return true;
  } catch {
    return false;
  }
}

/** Test-only helper to reset the process-wide cached compile-cache base directory. */
export function resetActiveCompileCacheDirForTests(directory?: string): void {
  activeCompileCacheBaseDir = directory;
}
