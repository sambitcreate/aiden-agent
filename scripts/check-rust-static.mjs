import { spawnSync as defaultSpawnSync } from "node:child_process";
import console from "node:console";
import { existsSync, readdirSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import { pathToFileURL } from "node:url";

export function discoverRustCrates(rootDir) {
  const nativeDir = path.join(rootDir, "native");
  if (!existsSync(nativeDir)) {
    return [];
  }
  return readdirSync(nativeDir, { withFileTypes: true })
    .filter(
      (entry) => entry.isDirectory() && existsSync(path.join(nativeDir, entry.name, "Cargo.toml")),
    )
    .map((entry) => ({
      name: entry.name,
      manifestPath: path.join(nativeDir, entry.name, "Cargo.toml"),
    }))
    .sort((a, b) => a.name.localeCompare(b.name));
}

export function resolveCargoCommand(env = process.env) {
  const explicit = String(env.CARGO ?? "").trim();
  if (explicit) {
    return explicit;
  }
  const homeCargo = path.join(
    os.homedir(),
    ".cargo",
    "bin",
    process.platform === "win32" ? "cargo.exe" : "cargo",
  );
  const pathDirs = String(env.PATH ?? "")
    .split(path.delimiter)
    .filter(Boolean);
  const cargoName = process.platform === "win32" ? "cargo.exe" : "cargo";
  for (const dir of pathDirs) {
    if (existsSync(path.join(dir, cargoName))) {
      return cargoName;
    }
  }
  if (existsSync(homeCargo)) {
    return homeCargo;
  }
  return cargoName;
}

export function shouldClippyCrate(crateName, platform = process.platform) {
  if (crateName === "linux-managed-payload") {
    return true;
  }
  if (crateName === "computer-use-broker") {
    return platform === "darwin";
  }
  return false;
}

export function resolveCargoTargetRoot(
  resolvedCwd,
  env = process.env,
  spawnSync = defaultSpawnSync,
) {
  const envCommonRoot = String(env.AIDEN_COMMON_ROOT ?? "").trim();
  if (envCommonRoot && existsSync(envCommonRoot)) {
    return path.resolve(envCommonRoot);
  }
  const commonDirResult = spawnSync(
    "git",
    ["rev-parse", "--path-format=absolute", "--git-common-dir"],
    {
      cwd: resolvedCwd,
      env,
      encoding: "utf8",
    },
  );
  if (!commonDirResult.error && commonDirResult.status === 0) {
    const commonDir = commonDirResult.stdout.trim();
    if (commonDir && path.basename(commonDir) === ".git") {
      const commonRoot = path.dirname(commonDir);
      if (existsSync(commonRoot)) {
        return commonRoot;
      }
    }
  }
  return resolvedCwd;
}

export function runCheckRustStatic({
  cwd = process.cwd(),
  env = process.env,
  platform = process.platform,
  spawnSync = defaultSpawnSync,
} = {}) {
  const resolvedCwd = path.resolve(cwd);
  const crates = discoverRustCrates(resolvedCwd);
  if (crates.length === 0) {
    return 0;
  }

  const cargoCommand = resolveCargoCommand(env);
  const targetRoot = resolveCargoTargetRoot(resolvedCwd, env, spawnSync);

  for (const crate of crates) {
    const crateDir = path.dirname(crate.manifestPath);
    const fmtResult = spawnSync(
      cargoCommand,
      ["fmt", "--manifest-path", crate.manifestPath, "--", "--check"],
      {
        cwd: crateDir,
        env,
        stdio: "inherit",
      },
    );
    if (fmtResult.error) {
      console.error(`Failed to run cargo fmt for ${crate.name}: ${fmtResult.error.message}`);
      return 1;
    }
    if (fmtResult.status !== 0) {
      return fmtResult.status ?? 1;
    }

    if (shouldClippyCrate(crate.name, platform)) {
      const targetDir = path.join(targetRoot, "build", "rust-static-check", crate.name);
      const clippyResult = spawnSync(
        cargoCommand,
        [
          "clippy",
          "--locked",
          "--all-targets",
          "--manifest-path",
          crate.manifestPath,
          "--",
          "-D",
          "warnings",
        ],
        {
          cwd: crateDir,
          env: {
            ...env,
            CARGO_TARGET_DIR: targetDir,
          },
          stdio: "inherit",
        },
      );
      if (clippyResult.error) {
        console.error(
          `Failed to run cargo clippy for ${crate.name}: ${clippyResult.error.message}`,
        );
        return 1;
      }
      if (clippyResult.status !== 0) {
        return clippyResult.status ?? 1;
      }
    }
  }

  return 0;
}

if (import.meta.url === pathToFileURL(path.resolve(process.argv[1] ?? "")).href) {
  const exitCode = runCheckRustStatic();
  if (exitCode !== 0) {
    process.exit(exitCode);
  }
}
