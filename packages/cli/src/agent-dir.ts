/**
 * Lightweight resolution of Aiden's agent directory (`~/.aiden/agent` or
 * `AIDEN_CODING_AGENT_DIR`) from the nearest `package.json`'s `piConfig`,
 * matching `@earendil-works/pi-coding-agent/dist/config.js` without loading
 * the Pi SDK bundle.
 */

import { existsSync, readFileSync } from "node:fs";
import { homedir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));

function stripBom(content: string): string {
  return content.startsWith("\uFEFF") ? content.slice(1) : content;
}

/** Convert Git Bash, MSYS, Cygwin, and WSL drive paths to a form native Windows APIs accept. */
function normalizeWindowsShellPath(filePath: string): string {
  if (!filePath.startsWith("/") || filePath.startsWith("//") || filePath.includes("\\"))
    return filePath;
  const match = /^\/(?:mnt\/|cygdrive\/)?([a-z])(?:\/(.*))?$/i.exec(filePath);
  if (!match) return filePath;
  const suffix = match[2]?.replaceAll("/", "\\");
  return `${match[1]!.toUpperCase()}:\\${suffix ?? ""}`;
}

/** Match `@earendil-works/pi-coding-agent`'s `expandTildePath` / `normalizePath`. */
export function expandTildePath(input: string): string {
  let normalized = input;
  if (process.platform === "win32") {
    normalized = normalizeWindowsShellPath(normalized);
  }
  const home = homedir();
  if (normalized === "~") return home;
  if (
    normalized.startsWith("~/") ||
    (process.platform === "win32" && normalized.startsWith("~\\"))
  ) {
    return join(home, normalized.slice(2));
  }
  if (/^file:\/\//.test(normalized)) {
    return fileURLToPath(normalized);
  }
  return normalized;
}

function findNodePackageDir(startDir: string): string {
  let dir = startDir;
  while (dir !== dirname(dir)) {
    if (existsSync(join(dir, "package.json"))) {
      const parent = dirname(dir);
      if (basename(dir) === "dist" && existsSync(join(parent, "package.json"))) {
        return parent;
      }
      return dir;
    }
    dir = dirname(dir);
  }
  return startDir;
}

function getPackageDir(): string {
  const envDir = process.env.PI_PACKAGE_DIR;
  if (envDir) return expandTildePath(envDir);
  return findNodePackageDir(__dirname);
}

interface PackagePiConfig {
  piConfig?: {
    name?: string;
    configDir?: string;
  };
}

let pkg: PackagePiConfig = {};
try {
  pkg = JSON.parse(
    stripBom(readFileSync(join(getPackageDir(), "package.json"), "utf-8")),
  ) as PackagePiConfig;
} catch (error) {
  if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
}

const APP_NAME = pkg.piConfig?.name || "pi";
const CONFIG_DIR_NAME = pkg.piConfig?.configDir || ".pi";
const ENV_AGENT_DIR = `${APP_NAME.toUpperCase()}_CODING_AGENT_DIR`;

/**
 * Resolve the agent config directory (e.g., `~/.aiden/agent`), honoring
 * `AIDEN_CODING_AGENT_DIR` at call time (never cached at module load).
 */
export function getCliAgentDir(): string {
  const envDir = process.env[ENV_AGENT_DIR];
  if (envDir) return expandTildePath(envDir);
  return join(homedir(), CONFIG_DIR_NAME, "agent");
}
