import { execFileSync, spawnSync } from "node:child_process";
import console from "node:console";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const DEFAULT_CACHE_PATH = path.join(REPO_ROOT, "node_modules/.cache/aiden-knip-fingerprint.json");

const CONFIG_INPUTS = [
  "knip.jsonc",
  "package.json",
  "package-lock.json",
  "tsconfig.json",
  "scripts/tsconfig.json",
  "packages/cli/package.json",
];

function gitText(args, cwd) {
  return execFileSync("git", args, {
    cwd,
    encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024,
  });
}

export function computeKnipFingerprint(cwd = REPO_ROOT) {
  const hash = createHash("sha256");
  hash.update("knip-fingerprint-v1\n");

  for (const relativePath of CONFIG_INPUTS) {
    const absolutePath = path.join(cwd, relativePath);
    if (existsSync(absolutePath)) {
      hash.update(`config:${relativePath}\n`);
      hash.update(readFileSync(absolutePath));
      hash.update("\n");
    }
  }

  try {
    const head = gitText(["rev-parse", "HEAD"], cwd).trim();
    const status = gitText(["status", "--porcelain", "-uall"], cwd);
    hash.update(`head:${head}\n`);
    hash.update(`status:${status}\n`);
    const dirtyPaths = status
      .split("\n")
      .filter(Boolean)
      .map((line) => line.slice(3).trim())
      .map((entry) => (entry.includes(" -> ") ? entry.split(" -> ").pop() : entry))
      .filter(Boolean)
      .sort();
    for (const dirtyPath of dirtyPaths) {
      const fullPath = path.join(cwd, dirtyPath);
      if (existsSync(fullPath)) {
        try {
          hash.update(`dirty:${dirtyPath}\n`);
          hash.update(readFileSync(fullPath));
          hash.update("\n");
        } catch {
          hash.update(`dirty-unreadable:${dirtyPath}\n`);
        }
      }
    }
  } catch {
    // Non-git directory fallback: force a unique fingerprint so we never serve a stale cache.
    hash.update(`non-git:${Date.now()}:${Math.random()}\n`);
  }

  return hash.digest("hex");
}

export function readCachedFingerprint(cachePath = DEFAULT_CACHE_PATH) {
  try {
    const parsed = JSON.parse(readFileSync(cachePath, "utf8"));
    return typeof parsed?.fingerprint === "string" ? parsed.fingerprint : null;
  } catch {
    return null;
  }
}

export function writeCachedFingerprint(fingerprint, cachePath = DEFAULT_CACHE_PATH) {
  mkdirSync(path.dirname(cachePath), { recursive: true });
  writeFileSync(cachePath, `${JSON.stringify({ fingerprint }, null, 2)}\n`, "utf8");
}

export function runKnipCheck({
  cwd = REPO_ROOT,
  cachePath = DEFAULT_CACHE_PATH,
  noCache = false,
  runKnip,
  stdout = (line) => console.log(line),
} = {}) {
  const fingerprint = computeKnipFingerprint(cwd);
  if (!noCache && readCachedFingerprint(cachePath) === fingerprint) {
    stdout(`[check:knip] cache hit (${fingerprint.slice(0, 12)})`);
    return { exitCode: 0, cached: true, fingerprint };
  }

  const exitCode = runKnip
    ? runKnip()
    : (() => {
        const knipBin = path.join(
          cwd,
          "node_modules/.bin",
          process.platform === "win32" ? "knip.cmd" : "knip",
        );
        const result = spawnSync(knipBin, ["--no-progress", "--no-config-hints"], {
          cwd,
          stdio: "inherit",
        });
        return result.status ?? 1;
      })();

  if (exitCode === 0 && !noCache) {
    writeCachedFingerprint(fingerprint, cachePath);
  }
  return { exitCode, cached: false, fingerprint };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const noCache = process.argv.includes("--no-cache") || process.env.AIDEN_KNIP_NO_CACHE === "1";
  const { exitCode } = runKnipCheck({ noCache });
  if (exitCode !== 0) {
    process.exit(exitCode);
  }
}
