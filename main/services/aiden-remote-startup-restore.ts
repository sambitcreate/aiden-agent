import { constants as fsConstants, promises as fsp } from "node:fs";
import path from "node:path";
import { isRecord } from "../shared/guards.js";
import {
  MAX_AIDEN_REMOTE_APPROVED_ROOTS,
  parseAidenRemoteApprovedRoot,
  type AidenRemoteApprovedRoot,
} from "./aiden-remote-approved-root-schema.js";

/**
 * The Remote Access state document's file name under userData. The service
 * (`aiden-remote-service-main.ts`) and the startup restore check share this so
 * the cold-launch check never reads a different file than the service writes.
 * Kept in this dependency-free module so main/index.ts can read it without
 * loading the lazy Remote Access chunk.
 */
export const AIDEN_REMOTE_STATE_FILE = "aiden-remote-v1.json";

/** The service's own state-file bound (`MAX_STATE_BYTES` in aiden-remote-service-main.ts). */
export const AIDEN_REMOTE_STATE_MAX_BYTES = 512 * 1_024;

type StateRead = { kind: "absent" } | { kind: "refused" } | { kind: "text"; text: string };

/**
 * Read the state file the way the service's store accepts it: a regular file,
 * not a link, at most the store's bound. The open never follows a link and
 * never blocks on a FIFO, so a planted special file can't stall launch.
 */
async function readStateFile(statePath: string): Promise<StateRead> {
  let handle: fsp.FileHandle | undefined;
  try {
    handle = await fsp.open(
      statePath,
      fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW | fsConstants.O_NONBLOCK,
    );
    const stat = await handle.stat();
    if (!stat.isFile() || stat.size > AIDEN_REMOTE_STATE_MAX_BYTES) return { kind: "refused" };
    const buffer = Buffer.alloc(AIDEN_REMOTE_STATE_MAX_BYTES + 1);
    const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
    if (bytesRead > AIDEN_REMOTE_STATE_MAX_BYTES) return { kind: "refused" };
    return { kind: "text", text: buffer.subarray(0, bytesRead).toString("utf8") };
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ENOENT"
      ? { kind: "absent" }
      : { kind: "refused" };
  } finally {
    await handle?.close().catch(() => undefined);
  }
}

/**
 * Whether startup must load and initialize the Remote Access service. Only a
 * missing file, or a pristine "off" document with no paired devices, no pending
 * Tailscale outcome and the MCP server off, lets startup skip it. Anything else,
 * including a corrupt, oversized, linked or special file, restores so the
 * service can resume or log a repair.
 */
export async function shouldRestoreAidenRemoteAtStartup(userDataPath: string): Promise<boolean> {
  const read = await readStateFile(path.join(userDataPath, AIDEN_REMOTE_STATE_FILE));
  if (read.kind === "absent") return false;
  // A link, special, oversized or unreadable file: the service's store refuses
  // it and owns the repair, so the service loads.
  if (read.kind === "refused") return true;
  try {
    const raw = JSON.parse(read.text) as Record<string, unknown>;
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

/**
 * Read persisted approved folder roots directly from `aiden-remote-v1.json` so
 * Bot capability catalog checks do not load or initialize the full Aiden Remote
 * service on profiles where Remote is off. Returns `null` when the file is
 * refused, unreadable, or corrupt/invalid so callers can fall back to the
 * full Remote runtime to own recovery.
 */
export async function readPersistedApprovedRoots(
  userDataPath: string,
): Promise<AidenRemoteApprovedRoot[] | null> {
  const read = await readStateFile(path.join(userDataPath, AIDEN_REMOTE_STATE_FILE));
  if (read.kind === "absent") return [];
  if (read.kind === "refused") return null;
  try {
    const raw: unknown = JSON.parse(read.text);
    if (
      !isRecord(raw) ||
      raw.version !== 1 ||
      !Array.isArray(raw.approvedRoots) ||
      raw.approvedRoots.length > MAX_AIDEN_REMOTE_APPROVED_ROOTS
    ) {
      return null;
    }
    const roots: AidenRemoteApprovedRoot[] = [];
    const seenIds = new Set<string>();
    for (const entry of raw.approvedRoots) {
      const parsed = parseAidenRemoteApprovedRoot(entry);
      if (!parsed || seenIds.has(parsed.id)) return null;
      seenIds.add(parsed.id);
      roots.push(parsed);
    }
    return roots;
  } catch {
    return null;
  }
}
