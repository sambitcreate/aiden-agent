import {
  closeSync,
  fsyncSync,
  linkSync,
  mkdtempSync,
  openSync,
  readFileSync,
  renameSync,
  rmdirSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { assertMcpPresetServer } from "../../../main/services/mcp-presets.js";
import type { McpServer } from "../../../main/services/types.js";
import { validateMcpServerMetadata } from "../../../renderer/shared/mcp-oauth-config.js";
import { withoutRetiredMcpServers } from "../../../renderer/shared/mcp-retired-servers.js";
import { migratedMcpDirectories, readLegacyMcpSource } from "./mcp-migration-probe.ts";
import { acquireLease, atomicJson, readJson } from "./state.ts";

function syncDirectory(path: string): void {
  const directory = openSync(path, "r");
  try {
    fsyncSync(directory);
  } finally {
    closeSync(directory);
  }
}

export function validateMcpServer(value: unknown): McpServer {
  if (!value || typeof value !== "object" || Array.isArray(value))
    throw new Error("Invalid MCP server.");
  const server = value as McpServer;
  if (server.authProvider !== undefined)
    throw new Error("MCP provider approvals from Aiden Agent do not apply to the CLI.");
  // Types first: a non-string id would otherwise stringify past the pattern ("undefined", "123").
  if (typeof server.id !== "string" || !server.id) throw new Error("MCP server needs a string id.");
  // Pi reads a leading + or - in tool lists as an include/exclude modifier.
  if (/^[+-]/.test(server.id)) throw new Error("MCP server id cannot begin with '+' or '-'.");
  if (!/^[a-z0-9][a-z0-9_-]{0,63}$/i.test(server.id))
    throw new Error(
      "MCP server id must start with a letter or digit and use at most 64 letters, digits, '_' or '-'.",
    );
  if (typeof server.name !== "string" || !server.name.trim())
    throw new Error("MCP server needs a non-empty name.");
  if (/^[+-]/.test(server.name.trim()))
    throw new Error("MCP server name cannot begin with '+' or '-'.");
  if (typeof server.enabled !== "boolean")
    throw new Error("MCP server needs a boolean enabled flag.");
  if (server.transport === "stdio") {
    if (
      typeof server.command !== "string" ||
      !server.command.trim() ||
      (server.args !== undefined &&
        (!Array.isArray(server.args) || server.args.some((arg) => typeof arg !== "string")))
    )
      throw new Error("Invalid MCP stdio command or arguments.");
  } else if (server.transport === "http") {
    if (typeof server.url !== "string" || !server.url.trim())
      throw new Error("Remote MCP needs a url.");
    let url: URL;
    try {
      url = new URL(server.url);
    } catch {
      throw new Error("Remote MCP url is not a valid URL.");
    }
    if (
      url.username ||
      url.password ||
      url.hash ||
      (url.protocol !== "https:" &&
        !(url.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)))
    )
      throw new Error("Remote MCP needs HTTPS (HTTP is permitted on loopback only).");
  } else throw new Error("Unknown MCP transport.");
  for (const fields of [server.env, server.headers])
    if (
      fields !== undefined &&
      (!fields ||
        typeof fields !== "object" ||
        Array.isArray(fields) ||
        Object.values(fields).some((value) => typeof value !== "string"))
    )
      throw new Error("MCP env and headers must be string maps.");
  // Exposure, the OAuth metadata override, the description and a pre-registered OAuth client: the desktop's rules.
  validateMcpServerMetadata(server);
  assertMcpPresetServer(server);
  return server;
}

/** Run the one-way legacy migration at most once per agent directory per process. */
export function migrateAidenMcpConfigOnce(dir: string): void {
  if (migratedMcpDirectories.has(dir)) return;
  migrateAidenMcpConfig(dir, validateMcpServer);
  migratedMcpDirectories.add(dir);
}

/**
 * Keep Aiden's server IDs and encrypted credentials separate from native pi MCP.
 * Retired (SSE) entries are not validated; they move to aiden-mcp.json as they
 * are, where the store drops them together with their stored credentials.
 */
export function migrateAidenMcpConfig(
  agentDir: string,
  validate: (server: unknown) => unknown,
  claimSource: typeof renameSync = renameSync,
): void {
  const legacy = join(agentDir, "mcp.json");
  const destination = join(agentDir, "aiden-mcp.json");
  // Startup and the first store construction in each process run this, so the
  // no-op paths (no legacy file, or a native pi config object) stay lock-free: a read must not contend with,
  // or throw beside, another process's writer. Anything else is re-read and
  // validated under the lease below.
  if (!readLegacyMcpSource(legacy)) return;
  const release = acquireLease(destination);
  try {
    // Parse, validate and back up the same snapshot, never two different reads.
    const source = readLegacyMcpSource(legacy);
    if (!source) return;
    const { bytes, servers: data } = source;
    withoutRetiredMcpServers(data).forEach(validate);
    const existing = readJson<unknown>(destination, undefined);
    if (
      existing !== undefined &&
      !isDeepStrictEqual(withoutRetiredMcpServers(existing), withoutRetiredMcpServers(data))
    ) {
      throw new Error(
        "Both mcp.json and aiden-mcp.json contain Aiden servers. Reconcile them before continuing; neither file was changed.",
      );
    }
    const backup = join(agentDir, "mcp.pre-pi-1.json");
    try {
      const fd = openSync(backup, "wx", 0o600);
      try {
        writeFileSync(fd, bytes);
        fsyncSync(fd);
      } finally {
        closeSync(fd);
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST" || !readFileSync(backup).equals(bytes))
        throw error;
    }
    // Publish first: a crash while retiring the source must not lose Aiden's inventory.
    if (existing === undefined) atomicJson(destination, data);
    const recoveryDir = mkdtempSync(join(agentDir, ".mcp-migration-"));
    const claimed = join(recoveryDir, "mcp.json");
    try {
      claimSource(legacy, claimed);
    } catch (error) {
      rmdirSync(recoveryDir);
      throw error;
    }
    try {
      syncDirectory(recoveryDir);
      syncDirectory(agentDir);
      if (!readFileSync(claimed).equals(bytes))
        throw new Error("MCP configuration changed during migration.");
      // Keep the retired inode: a writer that opened it before the rename can
      // still change it. Never unlink the live pathname or discard those bytes.
    } catch (error) {
      // Exclusive link publication restores the claimed source only if no new
      // native config exists. Preserve both files when another writer won.
      try {
        linkSync(claimed, legacy);
        syncDirectory(agentDir);
      } catch (restoreError) {
        if ((restoreError as NodeJS.ErrnoException).code !== "EEXIST") {
          throw new Error(
            `MCP migration needs reconciliation; the source is preserved at ${claimed}. ${String(restoreError)}`,
          );
        }
      }
      throw new Error(
        `MCP configuration changed during migration. Reconcile ${legacy} and the preserved source at ${claimed} before continuing. ${String(error)}`,
      );
    }
  } finally {
    release();
  }
}
