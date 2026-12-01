// Confined static discovery of `*.canvas.{tsx,jsx}` files and optional
// `.aiden/canvas/setup.{tsx,ts,jsx,js}` (design mode v2 Phase 6a, S391, S392,
// S405, S409). Never executes user code, never follows symlinks out of the
// confined app/workspace roots, and caches 5 s with an injectable clock.

import path from "node:path";
import { isComponentCanvasFile } from "../../../../renderer/shared/design-canvas/component-frame.js";
import { isPathInside } from "../../../shared/path-containment.js";
import { isProtectedCredentialPath } from "../../model-file-policy.js";
import { confinedRoot, routeFs, type RouteFs } from "../app-server/app-routes.js";
import {
  CANVAS_SETUP_CANDIDATES,
  COMPONENT_DISCOVERY_LIMITS,
  COMPONENT_DISCOVERY_SKIP_DIRS,
  defaultCanvasFileTitle,
  scanCanvasFile,
  type ScannedCanvasCard,
} from "./component-discovery-core.js";

export type DiscoveredCanvasFile = {
  file: string;
  title: string;
  cards: ScannedCanvasCard[];
  problem?: "unreadable";
};

export type ComponentDiscoveryResult = {
  ok: true;
  appRoot: string;
  files: DiscoveredCanvasFile[];
  setupFile?: string;
  setupScope?: "app" | "workspace";
  setupError?: "board-setup-duplicate-react";
  truncated: boolean;
};

export type ComponentDiscoveryFailure = {
  ok: false;
  appRoot: string;
  reason: "unconfined";
};

export type ComponentDiscoveryOutput = ComponentDiscoveryResult | ComponentDiscoveryFailure;

/**
 * Walks upward from `startDir` stopping at `workspaceReal` to find `node_modules/react/package.json`
 * and returns its realpath (or null if not installed within the workspace).
 * A `node_modules` directory inside the workspace may be a symlink (M-B).
 */
async function resolveWorkspaceReactRealpath(
  fs: RouteFs,
  workspaceReal: string,
  startDir: string,
): Promise<string | null> {
  let current = startDir;
  for (let steps = 0; steps < 64; steps += 1) {
    if (!isPathInside(workspaceReal, current)) break;
    const candidate = path.join(current, "node_modules", "react", "package.json");
    try {
      const real = await fs.realpath(candidate);
      return real;
    } catch {
      // keep walking upward inside workspaceReal
    }
    if (current === workspaceReal) break;
    const parent = path.dirname(current);
    if (parent === current) break;
    current = parent;
  }
  return null;
}

/** Confined single-handle read verifying no symlink on any segment and inode stability. */
async function confinedReadFile(
  fs: RouteFs,
  rootReal: string,
  relativePath: string,
  capBytes: number,
): Promise<{ ok: true; text: string } | { ok: false; missing: boolean }> {
  const segments = relativePath.split("/");
  let current = rootReal;
  for (let i = 0; i < segments.length - 1; i += 1) {
    current = path.join(current, segments[i]!);
    try {
      const stat = await fs.lstat(current);
      if (stat.isSymbolicLink() || !stat.isDirectory()) return { ok: false, missing: false };
    } catch (error) {
      return { ok: false, missing: (error as NodeJS.ErrnoException)?.code === "ENOENT" };
    }
  }
  const target = path.join(current, segments[segments.length - 1]!);
  try {
    const before = await fs.lstat(target);
    if (before.isSymbolicLink() || !before.isFile()) return { ok: false, missing: false };
    if (before.size > capBytes) return { ok: false, missing: false };
    const handle = await fs.readFile(target, capBytes);
    if (!handle) return { ok: false, missing: false };
    const after = await fs.lstat(target);
    if (after.isSymbolicLink() || !after.isFile() || after.dev !== handle.dev || after.ino !== handle.ino) {
      return { ok: false, missing: false };
    }
    const real = await fs.realpath(target);
    if (real !== target || !isPathInside(rootReal, real)) return { ok: false, missing: false };
    return { ok: true, text: handle.value };
  } catch (error) {
    return { ok: false, missing: (error as NodeJS.ErrnoException)?.code === "ENOENT" };
  }
}

async function findSetupInRoot(fs: RouteFs, rootReal: string): Promise<string | undefined> {
  for (const candidate of CANVAS_SETUP_CANDIDATES) {
    const read = await confinedReadFile(fs, rootReal, candidate, COMPONENT_DISCOVERY_LIMITS.maxSetupBytes);
    if (read.ok) return candidate;
  }
  return undefined;
}

/**
 * Discovers `*.canvas.{tsx,jsx}` files and optional `.aiden/canvas/setup.*`
 * for `(workspaceRoot, appRoot)` without executing any code.
 */
export async function discoverComponents(
  workspaceRoot: string,
  appRoot: string,
  fsOverrides: Partial<RouteFs> = {},
): Promise<ComponentDiscoveryOutput> {
  const fs = routeFs(fsOverrides);
  const appReal = await confinedRoot(fs, workspaceRoot, appRoot);
  if (!appReal) return { ok: false, appRoot, reason: "unconfined" };
  let workspaceReal: string;
  try {
    workspaceReal = await fs.realpath(workspaceRoot);
  } catch {
    return { ok: false, appRoot, reason: "unconfined" };
  }

  // BFS walk inside appReal
  const queue: Array<{ abs: string; rel: string; depth: number }> = [{ abs: appReal, rel: "", depth: 0 }];
  const foundFiles: string[] = [];
  let entriesSeen = 0;
  let truncated = false;

  while (queue.length > 0) {
    const current = queue.shift()!;
    let entries;
    try {
      if (fs.listOpened) {
        const opened = await fs.listOpened(current.abs);
        if (!opened) continue;
        const stat = await fs.lstat(current.abs);
        if (stat.isSymbolicLink() || stat.dev !== opened.dev || stat.ino !== opened.ino) continue;
        entries = opened.value;
      } else {
        const stat = await fs.lstat(current.abs);
        if (stat.isSymbolicLink() || !stat.isDirectory()) continue;
        entries = await fs.readdir(current.abs);
      }
    } catch {
      continue;
    }

    entries.sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      entriesSeen += 1;
      if (entriesSeen > COMPONENT_DISCOVERY_LIMITS.maxEntries) {
        truncated = true;
        queue.length = 0;
        break;
      }
      if (entry.isSymbolicLink()) continue;
      const name = entry.name;
      if (name.startsWith(".")) continue;
      const rel = current.rel ? `${current.rel}/${name}` : name;
      if (entry.isDirectory()) {
        if (COMPONENT_DISCOVERY_SKIP_DIRS.has(name.toLowerCase())) continue;
        if (current.depth + 1 > COMPONENT_DISCOVERY_LIMITS.maxDepth) {
          truncated = true;
          continue;
        }
        queue.push({ abs: path.join(current.abs, name), rel, depth: current.depth + 1 });
        continue;
      }
      if (!entry.isFile()) continue;
      if (!isComponentCanvasFile(rel)) continue;
      const wsRel = path.relative(workspaceReal, path.join(appReal, ...rel.split("/"))).split(path.sep).join("/");
      if (isProtectedCredentialPath(wsRel, "file")) continue;
      if (foundFiles.length >= COMPONENT_DISCOVERY_LIMITS.maxFiles) {
        truncated = true;
        queue.length = 0;
        break;
      }
      foundFiles.push(rel);
    }
  }

  foundFiles.sort((a, b) => a.localeCompare(b));

  const files: DiscoveredCanvasFile[] = [];
  let totalCards = 0;

  for (const rel of foundFiles) {
    const read = await confinedReadFile(fs, appReal, rel, COMPONENT_DISCOVERY_LIMITS.maxFileBytes);
    if (!read.ok) {
      files.push({ file: rel, title: defaultCanvasFileTitle(rel), cards: [], problem: "unreadable" });
      continue;
    }
    const scanned = scanCanvasFile(read.text);
    if (scanned.status === "unreadable") {
      files.push({ file: rel, title: defaultCanvasFileTitle(rel), cards: [], problem: "unreadable" });
      continue;
    }
    const room = Math.max(0, COMPONENT_DISCOVERY_LIMITS.maxTotalCards - totalCards);
    const cards = scanned.cards.slice(0, room);
    if (cards.length < scanned.cards.length) truncated = true;
    totalCards += cards.length;
    files.push({
      file: rel,
      title: scanned.meta?.title || defaultCanvasFileTitle(rel),
      cards,
    });
  }

  // Setup resolution: <appRoot>/.aiden/canvas/setup.* first, then <workspaceRoot>/.aiden/canvas/setup.* (S409)
  let setupFile = await findSetupInRoot(fs, appReal);
  let setupScope: "app" | "workspace" | undefined = setupFile ? "app" : undefined;
  let setupError: "board-setup-duplicate-react" | undefined;

  if (!setupFile && appReal !== workspaceReal) {
    const wsSetup = await findSetupInRoot(fs, workspaceReal);
    if (wsSetup) {
      const appReact = await resolveWorkspaceReactRealpath(fs, workspaceReal, appReal);
      const wsReact = await resolveWorkspaceReactRealpath(fs, workspaceReal, workspaceReal);
      if (appReact && wsReact && appReact === wsReact) {
        setupFile = wsSetup;
        setupScope = "workspace";
      } else {
        setupError = "board-setup-duplicate-react";
      }
    }
  }

  return {
    ok: true,
    appRoot,
    files,
    ...(setupFile ? { setupFile, setupScope } : {}),
    ...(setupError ? { setupError } : {}),
    truncated,
  };
}

export type ComponentDiscoveryService = {
  discover(workspaceRoot: string, appRoot: string, options?: { refresh?: boolean }): Promise<ComponentDiscoveryOutput>;
  invalidate(workspaceRoot: string, appRoot?: string): void;
  clear(): void;
};

/** 5 s cached component discovery with an injectable clock (S392, n1). */
export function createComponentDiscovery(deps: { now?: () => number; fs?: Partial<RouteFs> } = {}): ComponentDiscoveryService {
  const now = deps.now ?? Date.now;
  const cache = new Map<string, { at: number; result: ComponentDiscoveryOutput }>();
  const keyOf = (workspaceRoot: string, appRoot: string) => `${path.resolve(workspaceRoot)}\u0000${appRoot}`;

  return {
    async discover(workspaceRoot, appRoot, options = {}) {
      const key = keyOf(workspaceRoot, appRoot);
      const current = now();
      if (!options.refresh) {
        const hit = cache.get(key);
        if (hit && current - hit.at < COMPONENT_DISCOVERY_LIMITS.cacheTtlMs) {
          return hit.result;
        }
      }
      const result = await discoverComponents(workspaceRoot, appRoot, deps.fs);
      cache.set(key, { at: now(), result });
      return result;
    },
    invalidate(workspaceRoot, appRoot) {
      const prefix = `${path.resolve(workspaceRoot)}\u0000`;
      if (appRoot !== undefined) {
        cache.delete(`${prefix}${appRoot}`);
        return;
      }
      for (const k of [...cache.keys()]) {
        if (k.startsWith(prefix)) cache.delete(k);
      }
    },
    clear() {
      cache.clear();
    },
  };
}
