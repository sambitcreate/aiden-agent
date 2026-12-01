import { promises as fsp } from "node:fs";
import path from "node:path";

/**
 * The Remote Access state document's file name under userData. The service
 * (`aiden-remote-service-main.ts`) and the startup restore check share this so
 * the cold-launch check never reads a different file than the service writes.
 * Kept in this dependency-free module so main/index.ts can read it without
 * loading the lazy Remote Access chunk.
 */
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
 * Whether startup must load and initialize the Remote Access service. Only a
 * missing file, or a pristine "off" document with no paired devices, no pending
 * Tailscale outcome and the MCP server off, lets startup skip it. Anything else,
 * including a corrupt file, restores so the service can resume or log a repair.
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
