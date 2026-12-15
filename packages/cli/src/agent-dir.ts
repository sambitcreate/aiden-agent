/**
 * Lightweight resolution of Aiden's agent directory (`~/.aiden/agent` or
 * `AIDEN_CODING_AGENT_DIR`) from the app root's `package.json` `piConfig`,
 * matching `@earendil-works/pi-coding-agent/dist/config.js` without loading
 * the Pi SDK bundle.
 *
 * `appDir` comes from the CLI entry (or Pi's `PI_PACKAGE_DIR` override) rather
 * than `import.meta.url`, so this module obeys the CLI chunk-path rule and
 * does not depend on where esbuild places its chunk.
 */

import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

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
export function expandTildePath(
  input: string,
  platform: NodeJS.Platform = process.platform,
): string {
  let normalized = input;
  if (platform === "win32") {
    normalized = normalizeWindowsShellPath(normalized);
  }
  const home = homedir();
  if (normalized === "~") return home;
  if (normalized.startsWith("~/") || (platform === "win32" && normalized.startsWith("~\\"))) {
    return join(home, normalized.slice(2));
  }
  if (/^file:\/\//.test(normalized)) {
    return fileURLToPath(normalized);
  }
  return normalized;
}

interface PackagePiConfig {
  piConfig?: {
    name?: string;
    configDir?: string;
  };
}

function readPackageConfig(packageDir: string): PackagePiConfig {
  try {
    return JSON.parse(
      stripBom(readFileSync(join(packageDir, "package.json"), "utf-8")),
    ) as PackagePiConfig;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    return {};
  }
}

/**
 * Resolve the agent config directory (e.g., `~/.aiden/agent`), honoring
 * `AIDEN_CODING_AGENT_DIR` at call time (never cached at module load).
 * `appDir` is the directory holding the generated `package.json`; Pi's
 * `PI_PACKAGE_DIR` override wins when set, matching Pi's package resolution.
 */
export function getCliAgentDir(
  appDir: string,
  platform: NodeJS.Platform = process.platform,
): string {
  const envPackageDir = process.env.PI_PACKAGE_DIR;
  const packageDir = envPackageDir ? expandTildePath(envPackageDir, platform) : appDir;
  const pkg = readPackageConfig(packageDir);
  const appName = pkg.piConfig?.name || "pi";
  const configDirName = pkg.piConfig?.configDir || ".pi";
  const envDir = process.env[`${appName.toUpperCase()}_CODING_AGENT_DIR`];
  if (envDir) return expandTildePath(envDir, platform);
  return join(homedir(), configDirName, "agent");
}
