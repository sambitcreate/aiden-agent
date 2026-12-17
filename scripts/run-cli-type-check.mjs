import { execFileSync, spawnSync as defaultSpawnSync } from "node:child_process";
import console from "node:console";
import { existsSync, realpathSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { pathToFileURL } from "node:url";

export const CLI_HEAP_FLAG = "--max-old-space-size=4096";

function resolveCommonRoot(cwd, env) {
  if (env.AIDEN_COMMON_ROOT) {
    return path.resolve(env.AIDEN_COMMON_ROOT);
  }
  try {
    const commonGitDir = execFileSync(
      "git",
      ["rev-parse", "--path-format=absolute", "--git-common-dir"],
      {
        cwd,
        env,
        encoding: "utf8",
        stdio: ["ignore", "pipe", "ignore"],
      },
    ).trim();
    if (commonGitDir) {
      return path.dirname(commonGitDir);
    }
  } catch {
    // Fall back to cwd when not inside a Git checkout.
  }
  return cwd;
}

function appendNodeOption(existing, flag) {
  const trimmed = String(existing ?? "").trim();
  if (!trimmed) {
    return flag;
  }
  if (trimmed.split(/\s+/u).includes(flag)) {
    return trimmed;
  }
  return `${trimmed} ${flag}`;
}

export function runCliTypeCheck({
  cwd = process.cwd(),
  env = process.env,
  spawnSync = defaultSpawnSync,
} = {}) {
  const resolvedCwd = path.resolve(cwd);
  const commonRoot = resolveCommonRoot(resolvedCwd, env);
  const localCliNodeModules = path.join(resolvedCwd, "packages", "cli", "node_modules");
  const commonCliNodeModules = path.join(commonRoot, "packages", "cli", "node_modules");
  const isLinkedWorktree = commonRoot !== resolvedCwd;

  const worktreeLoaderActive =
    isLinkedWorktree &&
    Boolean(env.AIDEN_WORKTREE_ROOT) &&
    path.resolve(env.AIDEN_WORKTREE_ROOT) === resolvedCwd;

  let cliNodeModules = null;
  if (!worktreeLoaderActive && existsSync(localCliNodeModules)) {
    cliNodeModules = localCliNodeModules;
  } else if (isLinkedWorktree && existsSync(commonCliNodeModules)) {
    cliNodeModules = commonCliNodeModules;
  } else if (existsSync(localCliNodeModules)) {
    cliNodeModules = localCliNodeModules;
  } else {
    const installRoot = isLinkedWorktree ? commonRoot : resolvedCwd;
    const npmCommand = process.platform === "win32" ? "npm.cmd" : "npm";
    const installResult = spawnSync(npmCommand, ["--prefix", "packages/cli", "ci"], {
      cwd: installRoot,
      env,
      stdio: "inherit",
    });
    if (installResult.error) {
      throw installResult.error;
    }
    if (installResult.status !== 0) {
      return installResult.status ?? 1;
    }
    cliNodeModules = path.join(installRoot, "packages", "cli", "node_modules");
  }

  const rootNodeModules =
    !worktreeLoaderActive && existsSync(path.join(resolvedCwd, "node_modules"))
      ? path.join(resolvedCwd, "node_modules")
      : path.join(commonRoot, "node_modules");

  const tscCandidates = [
    path.join(cliNodeModules, "typescript", "bin", "tsc"),
    path.join(rootNodeModules, "typescript", "bin", "tsc"),
  ];
  const rawTscBin = tscCandidates.find((candidate) => existsSync(candidate));
  if (!rawTscBin) {
    console.error(
      `Could not locate TypeScript compiler in ${cliNodeModules} or ${rootNodeModules}.`,
    );
    return 1;
  }
  const tscBin = realpathSync(rawTscBin);

  const nextEnv = { ...env };
  nextEnv.NODE_OPTIONS = appendNodeOption(nextEnv.NODE_OPTIONS, CLI_HEAP_FLAG);

  if (
    isLinkedWorktree &&
    (!existsSync(localCliNodeModules) || !existsSync(path.join(resolvedCwd, "node_modules")))
  ) {
    nextEnv.AIDEN_WORKTREE_ROOT = resolvedCwd;
    nextEnv.AIDEN_COMMON_ROOT = commonRoot;
    const loaderPath = path.join(resolvedCwd, "scripts", "worktree-node-modules.mjs");
    if (existsSync(loaderPath)) {
      const importFlag = `--import=${pathToFileURL(loaderPath).href}`;
      nextEnv.NODE_OPTIONS = appendNodeOption(nextEnv.NODE_OPTIONS, importFlag);
    }
  }

  const result = spawnSync(
    process.execPath,
    [tscBin, "--noEmit", "--project", "packages/cli/tsconfig.json"],
    {
      cwd: resolvedCwd,
      env: nextEnv,
      stdio: "inherit",
    },
  );
  if (result.error) {
    throw result.error;
  }
  return result.status ?? 1;
}

if (import.meta.url === pathToFileURL(path.resolve(process.argv[1] ?? "")).href) {
  const exitCode = runCliTypeCheck();
  if (exitCode !== 0) {
    process.exit(exitCode);
  }
}
