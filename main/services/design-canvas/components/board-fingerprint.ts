// Confined launch surface hash for the component board consent card
// (design mode v2 Phase 6a, S394). Covers every file that executes or steers
// Vite in Node (`vite.config.*`, `postcss.config.*`, `tailwind.config.*`,
// `tsconfig.json`, `jsconfig.json`, `package.json`, lockfiles, RC/workspace
// files, and `aiden.mock.json`). Never hashes `*.canvas.tsx` or `.aiden/canvas/setup.*`.

import { createHash } from "node:crypto";
import { lstat, realpath } from "node:fs/promises";
import path from "node:path";
import { isPathInside } from "../../../shared/path-containment.js";
import { readBounded } from "../app-server/app-detect.js";
import { folderIdentity, hashBounded } from "../app-server/app-fingerprint.js";
import { parsePackageJson } from "../app-server/app-server-core.js";

const RC_CAP = 1024 * 1024;
const LOCK_CAP = 64 * 1024 * 1024;
const PACKAGE_JSON_CAP = 512 * 1024;
const MAX_FILE_NAME = 200;

const RC_FILES = [".npmrc", ".yarnrc", ".yarnrc.yml", "pnpm-workspace.yaml", ".pnpmfile.cjs", "bunfig.toml"] as const;
const LOCKFILES = ["package-lock.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb"] as const;
const CONFIG_EXTS = ["js", "mjs", "cjs", "ts", "mts", "cts"] as const;
const CONFIG_BASES = ["vite.config", "postcss.config", "tailwind.config"] as const;
const EXTRA_CONFIGS = ["tsconfig.json", "jsconfig.json", "aiden.mock.json"] as const;

const BOARD_CONFIG_FILES = [
  ...CONFIG_BASES.flatMap((base) => CONFIG_EXTS.map((ext) => `${base}.${ext}`)),
  ...EXTRA_CONFIGS,
];

export interface BoardSurfaceRead {
  fingerprint: string;
  launchFiles: string[];
  packageName?: string;
  dirs: {
    app: string;
    ids: { app: string };
  };
}

export type BoardSurfaceProblem = { problem: "launch-file-unreadable"; file: string };

class Refused extends Error {
  constructor(readonly result: BoardSurfaceProblem) {
    super(result.problem);
  }
}

export async function boardDirsUnchanged(dirs: BoardSurfaceRead["dirs"]): Promise<boolean> {
  try {
    if ((await realpath(dirs.app)) !== dirs.app) return false;
    const info = await lstat(dirs.app, { bigint: true });
    if (!info.isDirectory()) return false;
    return folderIdentity(info) === dirs.ids.app;
  } catch {
    return false;
  }
}

export async function readBoardSurface(
  workspaceRoot: string,
  appRoot: string,
): Promise<BoardSurfaceRead | BoardSurfaceProblem> {
  try {
    return await readSurface(workspaceRoot, appRoot);
  } catch (error) {
    if (error instanceof Refused) return error.result;
    throw error;
  }
}

async function readSurface(workspaceRoot: string, appRoot: string): Promise<BoardSurfaceRead> {
  const realRoot = await realpath(workspaceRoot);
  const relName = (absolute: string) => path.relative(realRoot, absolute).split(path.sep).join("/") || ".";
  const appDir = await realpath(appRoot === "." ? realRoot : path.join(realRoot, ...appRoot.split("/")));
  if (!isPathInside(realRoot, appDir)) throw new Refused({ problem: "launch-file-unreadable", file: appRoot });

  const entries: Array<[string, string]> = [];
  const launchFiles: string[] = [];
  const seen = new Set<string>();

  const hashFile = async (absolute: string, cap: number, listed: boolean): Promise<void> => {
    const name = relName(absolute).slice(0, MAX_FILE_NAME);
    if (seen.has(absolute)) return;
    seen.add(absolute);
    const result = await hashBounded(absolute, cap);
    if ("unreadable" in result) throw new Refused({ problem: "launch-file-unreadable", file: name });
    const value = "hash" in result ? result.hash : "missing";
    entries.push([name, value]);
    if (listed && value !== "missing" && !name.startsWith("..")) launchFiles.push(name);
  };

  // App package.json (required)
  const appPkgPath = path.join(appDir, "package.json");
  const pkgText = await readBounded(appPkgPath, PACKAGE_JSON_CAP);
  if (pkgText === null) throw new Refused({ problem: "launch-file-unreadable", file: relName(appPkgPath) });
  const appPkg = parsePackageJson(pkgText);
  await hashFile(appPkgPath, PACKAGE_JSON_CAP, false);

  // Walk from appDir up to realRoot for lockfiles and RC/workspace files
  const dirsToCheck: string[] = [];
  for (let current = appDir; ; current = path.dirname(current)) {
    dirsToCheck.push(current);
    if (current === realRoot || !isPathInside(realRoot, current) || path.dirname(current) === current) break;
  }
  for (const dir of dirsToCheck) {
    if (dir !== appDir) {
      const rootPkg = path.join(dir, "package.json");
      const res = await hashBounded(rootPkg, PACKAGE_JSON_CAP);
      if ("unreadable" in res) throw new Refused({ problem: "launch-file-unreadable", file: relName(rootPkg) });
      if ("hash" in res) entries.push([relName(rootPkg), res.hash]);
    }
    for (const lock of LOCKFILES) {
      const abs = path.join(dir, lock);
      const res = await hashBounded(abs, LOCK_CAP);
      if ("unreadable" in res) throw new Refused({ problem: "launch-file-unreadable", file: relName(abs) });
      if ("hash" in res) entries.push([relName(abs), res.hash]);
    }
    for (const rc of RC_FILES) {
      await hashFile(path.join(dir, rc), RC_CAP, true);
    }
  }

  // Board config files in appDir (and workspaceRoot tsconfig/tailwind/postcss when nested)
  for (const name of BOARD_CONFIG_FILES) {
    const abs = path.join(appDir, name);
    const res = await hashBounded(abs, RC_CAP);
    if ("missing" in res) continue;
    await hashFile(abs, RC_CAP, true);
  }
  if (appDir !== realRoot) {
    for (const name of ["tsconfig.json", "jsconfig.json"]) {
      const abs = path.join(realRoot, name);
      const res = await hashBounded(abs, RC_CAP);
      if ("missing" in res) continue;
      await hashFile(abs, RC_CAP, true);
    }
  }

  entries.sort(([a], [b]) => a.localeCompare(b));
  const fingerprint = createHash("sha256")
    .update(JSON.stringify({ version: 1, kind: "board", checkout: realRoot, appRoot, entries }))
    .digest("hex");

  const appInfo = await lstat(appDir, { bigint: true });
  return {
    fingerprint,
    launchFiles: [...new Set(launchFiles)].sort(),
    ...(typeof appPkg?.name === "string" && appPkg.name ? { packageName: appPkg.name } : {}),
    dirs: { app: appDir, ids: { app: folderIdentity(appInfo) } },
  };
}
