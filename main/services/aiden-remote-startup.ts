import * as fsp from "node:fs/promises";
import path from "node:path";

/** Persisted state file for Aiden Remote Access and Aiden's MCP server. */
export const AIDEN_REMOTE_STATE_FILE = "aiden-remote-v1.json";

async function pathExistsOnDisk(filePath: string): Promise<boolean> {
  try {
    await fsp.stat(filePath);
    return true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
    return true;
  }
}

/**
 * Decides whether startup needs to load the Remote Access / MCP runtime.
 * Kept in a minimal module so `main/index.ts` can skip loading the Remote
 * bundle on profiles where both Remote Access and the MCP server are off.
 */
export async function shouldRestoreAidenRemoteAtStartup(userDataPath: string): Promise<boolean> {
  const statePath = path.join(userDataPath, AIDEN_REMOTE_STATE_FILE);
  if (!(await pathExistsOnDisk(statePath))) return false;
  try {
    const raw = JSON.parse(await fsp.readFile(statePath, "utf8")) as Record<string, unknown>;
    if (
      raw &&
      typeof raw === "object" &&
      !Array.isArray(raw) &&
      raw.version === 1 &&
      raw.enabled === false &&
      typeof raw.displayName === "string" &&
      typeof raw.lanPortCommitted === "boolean" &&
      raw.tailscalePendingOutcome === undefined &&
      Array.isArray(raw.devices) &&
      raw.devices.length === 0
    ) {
      const mcpServer = raw.mcpServer as Record<string, unknown> | undefined;
      if (!mcpServer || mcpServer.enabled !== true) return false;
    }
  } catch {
    // Corrupt state files fall through to initializeAidenRemoteService() so startup logs the repair error.
  }
  return true;
}
