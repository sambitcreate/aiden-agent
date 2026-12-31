// Board runtime eligibility, workspace-confined package resolution, Vite 5-8 &
// React >= 18 validation, Next.js bundled-vite eligibility, Node-only engines.node
// check, and unpacked runner path resolution (design mode v2 Phases 6a & 6b,
// S395, S407, S412, S420, S422–S424, M-B, m-A, m-C, m10).

import { access, lstat, readFile, realpath } from "node:fs/promises";
import path from "node:path";
import type { DesignAppProblem, FrameworkId } from "../../../../renderer/shared/design-app.js";
import { isPathInside } from "../../../shared/path-containment.js";
import { resolveExecutable } from "../../node-toolchain.js";
import type { DetectedApp } from "../app-server/app-server-core.js";
import {
  defaultAppToolchainDeps,
  resolveDesignNode,
  type DesignNodeResolution,
} from "../app-server/app-toolchain.js";
import {
  bundledRuntimeDir,
  designBoardRunnerDir,
  e2eDesignBoardNodeModules,
  isBundledRuntimeReady,
  readBundledRunnerSpec,
  type BundledRunnerSpec,
} from "./board-runtime-install.js";

const VITE_FAMILY_FRAMEWORKS: ReadonlySet<FrameworkId> = new Set([
  "vite",
  "tanstack-router",
  "react-router",
  "remix",
  "tanstack-start",
]);

const VITE_CONFIG_FILES = [
  "vite.config.ts",
  "vite.config.mts",
  "vite.config.cts",
  "vite.config.js",
  "vite.config.mjs",
  "vite.config.cjs",
] as const;

export const SUPPORTED_BOARD_VITE_MAJORS = { min: 5, max: 8 } as const;
export const SUPPORTED_BOARD_REACT_MIN_MAJOR = 18;

export type BoardRuntimeReady =
  | {
      ok: true;
      runtime: "app-vite";
      node: string;
      nodeVersion: string;
      viteEntry: string;
      viteMajor: number;
      reactMajor: number;
    }
  | {
      ok: true;
      runtime: "bundled-vite";
      node: string;
      nodeVersion: string;
      npm?: string;
      viteMajor: number;
      reactMajor: number;
      spec: BundledRunnerSpec;
      runtimeDir: string;
      e2eNodeModules?: string;
      readyRuntime?: {
        viteEntry: string;
        reactPluginEntry: string;
        nodeModulesDir: string;
      };
      needsInstall: boolean;
    };

export type BoardRuntimeResult = BoardRuntimeReady | ({ ok: false } & DesignAppProblem);

export type BoardRuntimeDeps = {
  runtime?: {
    isPackaged: boolean;
    env: NodeJS.ProcessEnv;
    resourcesPath?: string;
    appPath?: string;
  };
  userDataDir?: string;
  runnerDir?: string;
  resolveNode?: () => Promise<DesignNodeResolution>;
  resolveNpm?: (nodePath: string) => Promise<string | null>;
};

async function hasViteConfigFile(appDir: string): Promise<boolean> {
  for (const name of VITE_CONFIG_FILES) {
    try {
      const info = await lstat(path.join(appDir, name));
      if (info.isFile() && !info.isSymbolicLink()) return true;
    } catch {
      // missing
    }
  }
  return false;
}

/**
 * 6a/6b (S407, S420): resolves component board runtime support for an app root.
 * - `"app-vite"`: 3d mock app or Vite-family React app with `vite.config.*`.
 * - `"bundled-vite"`: Next.js React app (uses Aiden's bundled Vite + React plugin + Next shims).
 * - `"not-react"`: non-React app (Vue, Svelte, Angular, Nuxt, plain Astro).
 * - `"not-supported"`: CRA, Gatsby, classic Remix, vinxi TanStack Start, `remix-3`, or Vite-family without `vite.config.*`.
 */
export async function resolveBoardAppSupport(
  workspaceRoot: string,
  app: Pick<DetectedApp, "root" | "framework" | "usesReact" | "mock">,
): Promise<"app-vite" | "bundled-vite" | "not-react" | "not-supported"> {
  if (!app.usesReact) return "not-react";
  if (app.mock === true) return "app-vite";
  if (app.framework === "next") return "bundled-vite";
  if (!app.framework || !VITE_FAMILY_FRAMEWORKS.has(app.framework)) return "not-supported";
  let workspaceReal: string;
  let appReal: string;
  try {
    workspaceReal = await realpath(workspaceRoot);
    appReal = await realpath(
      app.root === "." ? workspaceReal : path.join(workspaceReal, ...app.root.split("/")),
    );
  } catch {
    return "not-supported";
  }
  if (!isPathInside(workspaceReal, appReal)) return "not-supported";
  return (await hasViteConfigFile(appReal)) ? "app-vite" : "not-supported";
}

/** Backwards-compatible wrapper for Vite-family eligibility (6a). */
export async function isViteFamilyApp(
  workspaceRoot: string,
  app: Pick<DetectedApp, "root" | "framework" | "usesReact" | "mock">,
): Promise<"ok" | "not-react" | "not-supported"> {
  const support = await resolveBoardAppSupport(workspaceRoot, app);
  if (support === "app-vite") return "ok";
  if (support === "not-react") return "not-react";
  return "not-supported";
}

function parseSemver(version: string): [number, number, number] | null {
  const m = /^v?(\d+)\.(\d+)\.(\d+)/u.exec(version.trim());
  if (!m) return null;
  return [Number(m[1]), Number(m[2]), Number(m[3])];
}

function compareSemver(a: [number, number, number], b: [number, number, number]): number {
  if (a[0] !== b[0]) return a[0] - b[0];
  if (a[1] !== b[1]) return a[1] - b[1];
  return a[2] - b[2];
}

function satisfiesClause(ver: [number, number, number], clause: string): boolean {
  const parts = clause.trim().split(/\s+/u).filter(Boolean);
  if (parts.length === 0) return true;
  for (const part of parts) {
    const caret = /^\^(\d+)(?:\.(\d+))?(?:\.(\d+))?$/u.exec(part);
    if (caret) {
      const maj = Number(caret[1]);
      const min = Number(caret[2] ?? 0);
      const pat = Number(caret[3] ?? 0);
      if (ver[0] !== maj || compareSemver(ver, [maj, min, pat]) < 0) return false;
      continue;
    }
    const gte = /^>=(\d+)(?:\.(\d+))?(?:\.(\d+))?$/u.exec(part);
    if (gte) {
      const target: [number, number, number] = [
        Number(gte[1]),
        Number(gte[2] ?? 0),
        Number(gte[3] ?? 0),
      ];
      if (compareSemver(ver, target) < 0) return false;
      continue;
    }
    const gt = /^>(\d+)(?:\.(\d+))?(?:\.(\d+))?$/u.exec(part);
    if (gt) {
      const target: [number, number, number] = [
        Number(gt[1]),
        Number(gt[2] ?? 0),
        Number(gt[3] ?? 0),
      ];
      if (compareSemver(ver, target) <= 0) return false;
      continue;
    }
    const exact = /^=?(\d+)\.(\d+)\.(\d+)$/u.exec(part);
    if (exact) {
      if (compareSemver(ver, [Number(exact[1]), Number(exact[2]), Number(exact[3])]) !== 0)
        return false;
      continue;
    }
  }
  return true;
}

/** Evaluates Vite's `engines.node` range (OR-separated clauses like `^20.19.0 || >=22.12.0`). */
export function checkNodeSatisfiesViteEngines(
  nodeVersion: string,
  enginesNode: string | undefined,
): boolean {
  if (!enginesNode || !enginesNode.trim()) return true;
  const parsed = parseSemver(nodeVersion);
  if (!parsed) return false;
  const alternatives = enginesNode
    .split("||")
    .map((part) => part.trim())
    .filter(Boolean);
  if (alternatives.length === 0) return true;
  return alternatives.some((clause) => satisfiesClause(parsed, clause));
}

/**
 * Walks upward from `startDir` stopping at `stopDir` for `node_modules/<pkg>/package.json`.
 * Allows `node_modules` (or `<pkg>`) inside the workspace to be a symlink (M-B).
 */
async function findPackageInWalk(
  startDir: string,
  stopDir: string | null,
  pkgName: string,
): Promise<{ pkgDir: string; pkgJson: Record<string, unknown> } | null> {
  let current = startDir;
  for (let steps = 0; steps < 64; steps += 1) {
    if (stopDir !== null && !isPathInside(stopDir, current)) break;
    const candidate = path.join(current, "node_modules", pkgName, "package.json");
    try {
      const raw = JSON.parse(await readFile(candidate, "utf8")) as Record<string, unknown>;
      const realPkgDir = await realpath(path.dirname(candidate));
      return { pkgDir: realPkgDir, pkgJson: raw };
    } catch {
      // continue upward
    }
    if (stopDir !== null && current === stopDir) break;
    const parent = path.dirname(current);
    if (parent === current) break;
    current = parent;
  }
  return null;
}

async function resolveViteEntry(
  pkgDir: string,
  pkgJson: Record<string, unknown>,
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
  if (typeof pkgJson.main === "string") candidates.push(pkgJson.main);
  candidates.push("dist/node/index.js", "dist/node/index.cjs");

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

async function resolveDesignNpm(nodePath: string, env: NodeJS.ProcessEnv): Promise<string | null> {
  const managerDeps = defaultAppToolchainDeps(env).manager;
  const besideNode = path.join(path.dirname(nodePath), "npm");
  if (await managerDeps.isExecutable(besideNode)) {
    return besideNode;
  }
  return resolveExecutable("npm", managerDeps);
}

/**
 * Validates framework eligibility, resolves `vite` & `react` (for Vite-family)
 * or `react` & `react-dom` + bundled runner spec (for Next.js) confined to
 * `workspaceReal` (accepting symlinked `node_modules` inside workspace, refusing
 * hoisted-only-above-workspace with `open-repo-root` hint), checks Vite 5–8,
 * React ≥ 18, and checks standalone Node against Vite's `engines.node` (m-C, m10).
 */
export async function resolveBoardRuntime(
  workspaceRoot: string,
  app: DetectedApp,
  deps: BoardRuntimeDeps = {},
): Promise<BoardRuntimeResult> {
  const support = await resolveBoardAppSupport(workspaceRoot, app);
  if (support === "not-react") return { ok: false, problem: "not-react" };
  if (support === "not-supported")
    return {
      ok: false,
      problem: "not-supported",
      ...(app.framework ? { framework: app.framework } : {}),
    };

  let workspaceReal: string;
  let appReal: string;
  try {
    workspaceReal = await realpath(workspaceRoot);
    appReal = await realpath(
      app.root === "." ? workspaceReal : path.join(workspaceReal, ...app.root.split("/")),
    );
  } catch {
    return { ok: false, problem: "no-access" };
  }
  if (!isPathInside(workspaceReal, appReal)) return { ok: false, problem: "no-access" };

  if (support === "bundled-vite") {
    const reactPkg = await findPackageInWalk(appReal, workspaceReal, "react");
    const reactDomPkg = await findPackageInWalk(appReal, workspaceReal, "react-dom");
    if (!reactPkg || !reactDomPkg) {
      const parentOfWs = path.dirname(workspaceReal);
      const above =
        parentOfWs !== workspaceReal
          ? ((await findPackageInWalk(parentOfWs, null, "react")) ??
            (await findPackageInWalk(parentOfWs, null, "react-dom")))
          : null;
      return above
        ? { ok: false, problem: "not-installed", hint: "open-repo-root" }
        : { ok: false, problem: "not-installed" };
    }

    const reactVerStr =
      typeof reactPkg.pkgJson.version === "string" ? reactPkg.pkgJson.version : "";
    const reactSemver = parseSemver(reactVerStr);
    if (!reactSemver || reactSemver[0] < SUPPORTED_BOARD_REACT_MIN_MAJOR) {
      return {
        ok: false,
        problem: "board-react-unsupported",
        ...(reactVerStr ? { found: reactVerStr } : {}),
      };
    }

    const runtimeEnv = deps.runtime ?? { isPackaged: false, env: process.env };
    const runnerDir =
      deps.runnerDir ??
      designBoardRunnerDir({
        isPackaged: runtimeEnv.isPackaged,
        resourcesPath: runtimeEnv.resourcesPath ?? process.resourcesPath ?? process.cwd(),
        appPath: runtimeEnv.appPath ?? process.cwd(),
      });
    let spec: BundledRunnerSpec;
    try {
      spec = await readBundledRunnerSpec(runnerDir);
    } catch {
      return { ok: false, problem: "unavailable" };
    }

    const nodeRes = await (deps.resolveNode
      ? deps.resolveNode()
      : resolveDesignNode({ isPackaged: runtimeEnv.isPackaged, env: runtimeEnv.env }));
    if (!nodeRes.ok) return { ok: false, problem: "node-missing" };
    if (spec.enginesNode && !checkNodeSatisfiesViteEngines(nodeRes.version, spec.enginesNode)) {
      return {
        ok: false,
        problem: "node-too-old",
        required: spec.enginesNode,
        found: nodeRes.version,
      };
    }

    const e2eNodeModules = e2eDesignBoardNodeModules({
      isPackaged: runtimeEnv.isPackaged,
      env: runtimeEnv.env,
    });
    const userDataDir = deps.userDataDir;
    if (!userDataDir) {
      return { ok: false, problem: "unavailable" };
    }
    const targetRuntimeDir = bundledRuntimeDir(userDataDir, spec.lockHash, {
      e2e: Boolean(e2eNodeModules),
    });
    const readyCheck = await isBundledRuntimeReady(targetRuntimeDir, spec, {
      isPackaged: runtimeEnv.isPackaged,
    });

    let npmPath: string | undefined;
    if (!readyCheck.ready && !e2eNodeModules) {
      const resolvedNpm = await (deps.resolveNpm
        ? deps.resolveNpm(nodeRes.node)
        : resolveDesignNpm(nodeRes.node, runtimeEnv.env));
      if (!resolvedNpm) {
        return { ok: false, problem: "manager-missing", manager: "npm" };
      }
      npmPath = resolvedNpm;
    }

    const viteMajor = parseSemver(spec.viteVersion)?.[0] ?? 8;
    return {
      ok: true,
      runtime: "bundled-vite",
      node: nodeRes.node,
      nodeVersion: nodeRes.version,
      ...(npmPath ? { npm: npmPath } : {}),
      viteMajor,
      reactMajor: reactSemver[0],
      spec,
      runtimeDir: targetRuntimeDir,
      ...(e2eNodeModules ? { e2eNodeModules } : {}),
      ...(readyCheck.ready
        ? {
            readyRuntime: {
              viteEntry: readyCheck.viteEntry,
              reactPluginEntry: readyCheck.reactPluginEntry,
              nodeModulesDir: readyCheck.nodeModulesDir,
            },
          }
        : {}),
      needsInstall: !readyCheck.ready,
    };
  }

  // 1. Confined upward walk stopping at workspaceReal (M-B)
  const vitePkg = await findPackageInWalk(appReal, workspaceReal, "vite");
  const reactPkg = await findPackageInWalk(appReal, workspaceReal, "react");
  if (!vitePkg || !reactPkg) {
    // Check if hoisted above workspaceReal so we can give the exact hint (M-B)
    const parentOfWs = path.dirname(workspaceReal);
    const above =
      parentOfWs !== workspaceReal ? await findPackageInWalk(parentOfWs, null, "vite") : null;
    return above
      ? { ok: false, problem: "not-installed", hint: "open-repo-root" }
      : { ok: false, problem: "not-installed" };
  }

  // 2. Vite major 5..8 (M4, S407)
  const viteVerStr = typeof vitePkg.pkgJson.version === "string" ? vitePkg.pkgJson.version : "";
  const viteSemver = parseSemver(viteVerStr);
  if (
    !viteSemver ||
    viteSemver[0] < SUPPORTED_BOARD_VITE_MAJORS.min ||
    viteSemver[0] > SUPPORTED_BOARD_VITE_MAJORS.max
  ) {
    return {
      ok: false,
      problem: "board-vite-unsupported",
      ...(viteVerStr ? { found: viteVerStr } : {}),
    };
  }

  // 3. React >= 18 (M4, M9, S407)
  const reactVerStr = typeof reactPkg.pkgJson.version === "string" ? reactPkg.pkgJson.version : "";
  const reactSemver = parseSemver(reactVerStr);
  if (!reactSemver || reactSemver[0] < SUPPORTED_BOARD_REACT_MIN_MAJOR) {
    return {
      ok: false,
      problem: "board-react-unsupported",
      ...(reactVerStr ? { found: reactVerStr } : {}),
    };
  }

  // 4. Node-only toolchain resolution + Vite engines.node check (M10, m-C, S412, m1)
  const nodeRes = await (deps.resolveNode
    ? deps.resolveNode()
    : resolveDesignNode(deps.runtime ?? { isPackaged: false, env: process.env }));
  if (!nodeRes.ok) return { ok: false, problem: "node-missing" };
  const engines = (vitePkg.pkgJson.engines as Record<string, unknown> | undefined)?.node;
  const enginesNode = typeof engines === "string" ? engines : undefined;
  if (enginesNode && !checkNodeSatisfiesViteEngines(nodeRes.version, enginesNode)) {
    return { ok: false, problem: "node-too-old", required: enginesNode, found: nodeRes.version };
  }

  const viteEntry = await resolveViteEntry(vitePkg.pkgDir, vitePkg.pkgJson);
  if (!viteEntry)
    return {
      ok: false,
      problem: "board-vite-unsupported",
      ...(viteVerStr ? { found: viteVerStr } : {}),
    };

  return {
    ok: true,
    runtime: "app-vite",
    node: nodeRes.node,
    nodeVersion: nodeRes.version,
    viteEntry,
    viteMajor: viteSemver[0],
    reactMajor: reactSemver[0],
  };
}

/** Resolves the bundled runner path (`app.asar.unpacked` when packaged, `build/main` when unpackaged). */
export function resolveBoardRunnerPath(runtime: {
  isPackaged: boolean;
  resourcesPath: string;
  appPath: string;
}): string {
  return runtime.isPackaged
    ? path.join(
        runtime.resourcesPath,
        "app.asar.unpacked",
        "build",
        "main",
        "design-board-runner.mjs",
      )
    : path.join(runtime.appPath, "build", "main", "design-board-runner.mjs");
}
