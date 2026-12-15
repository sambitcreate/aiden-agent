/**
 * Lock-free, validator-free probe for legacy Aiden `mcp.json` arrays.
 * Loaded during CLI startup so commands with no pending migration never
 * evaluate lease, preset, or OAuth metadata modules.
 */

import { readFileSync } from "node:fs";
import { join } from "node:path";

export const migratedMcpDirectories = new Set<string>();

/**
 * Read the native file only to recognise a legacy Aiden array. Anything else
 * (absent, a native pi object, unreadable, or malformed) belongs to pi and must
 * never block Aiden: an unusable file is skipped with a one-line warning.
 */
export function readLegacyMcpSource(
  legacy: string,
): { bytes: Buffer; servers: unknown[] } | undefined {
  let bytes: Buffer;
  try {
    bytes = readFileSync(legacy);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT")
      process.stderr.write(
        `aiden: skipped MCP migration; ${legacy} is unreadable (${(error as NodeJS.ErrnoException).code ?? "error"}).\n`,
      );
    return undefined;
  }
  let data: unknown;
  try {
    data = JSON.parse(bytes.toString("utf8"));
  } catch {
    process.stderr.write(`aiden: skipped MCP migration; ${legacy} is not valid JSON.\n`);
    return undefined;
  }
  return Array.isArray(data) ? { bytes, servers: data } : undefined;
}

/**
 * Returns true when `agentDir/mcp.json` holds a legacy Aiden server array that
 * still needs full migration. No-op and skipped cases are recorded in
 * `migratedMcpDirectories` so `aiden mcp` does not repeat warnings.
 */
export function probeLegacyMcpConfig(agentDir: string): boolean {
  if (migratedMcpDirectories.has(agentDir)) return false;
  if (!readLegacyMcpSource(join(agentDir, "mcp.json"))) {
    migratedMcpDirectories.add(agentDir);
    return false;
  }
  return true;
}
