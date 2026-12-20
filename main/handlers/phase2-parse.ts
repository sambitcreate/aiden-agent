import {
  mcpOAuthMetadataUrlForServer,
  validateMcpServerMetadata,
} from "../../renderer/shared/mcp-oauth-config.js";
import { normalizeMcpExposureFields } from "../../renderer/shared/mcp-exposure.js";
// Pure parsing helpers for the phase-2 IPC handlers (Skills, MCP servers),
// extracted so they can be unit-tested without importing Electron.
// See handlers/phase2.ts.

import { asString } from "../shared/guards.js";
import {
  MAX_CONFIG_ID_LENGTH,
  type McpServer,
  type McpTransport,
  type Skill,
} from "../services/types.js";
import { isConfiguredSkill } from "../services/skill-config-limits.js";

function boundedId(value: unknown): string {
  const id = asString(value, "id");
  if (!id.trim()) {
    throw new Error('Expected non-empty string for "id".');
  }
  if (id.length > MAX_CONFIG_ID_LENGTH) {
    throw new Error(`Expected "id" to be at most ${MAX_CONFIG_ID_LENGTH} characters.`);
  }
  return id;
}

export function parseSkill(value: unknown): Skill {
  if (typeof value !== "object" || value === null) throw new Error("Invalid skill payload.");
  const s = value as Record<string, unknown>;
  const skill: Skill = {
    id: boundedId(s.id),
    name: asString(s.name, "name"),
    description: typeof s.description === "string" ? s.description : "",
    instructions: typeof s.instructions === "string" ? s.instructions : "",
    enabled: typeof s.enabled === "boolean" ? s.enabled : true,
  };
  if (!isConfiguredSkill(skill)) {
    throw new Error("Skill payload exceeds Aiden's configured-skill safety limits.");
  }
  return skill;
}

export function parseStringRecord(value: unknown): Record<string, string> | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
    if (typeof v === "string") out[k] = v;
  }
  return Object.keys(out).length ? out : undefined;
}

export function parseMcpServer(value: unknown): McpServer {
  if (typeof value !== "object" || value === null) throw new Error("Invalid MCP server payload.");
  const s = value as Record<string, unknown>;
  if (s.transport === "sse") {
    throw new Error(
      "Legacy SSE MCP servers are no longer supported. Use the server's Streamable HTTP URL instead.",
    );
  }
  const transport: McpTransport = s.transport === "http" ? "http" : "stdio";
  validateMcpServerMetadata({ ...s, transport });
  const args = Array.isArray(s.args)
    ? s.args.filter((argument): argument is string => typeof argument === "string")
    : undefined;
  const allowedWorkspaceIds = Array.isArray(s.allowedWorkspaceIds)
    ? [
        ...new Set(
          s.allowedWorkspaceIds
            .filter(
              (entry): entry is string => typeof entry === "string" && entry.trim().length > 0,
            )
            .map((entry) => entry.trim())
            .slice(0, 500),
        ),
      ].sort()
    : undefined;
  return {
    id: boundedId(s.id),
    name: asString(s.name, "name"),
    transport,
    command: typeof s.command === "string" ? s.command : undefined,
    args: args?.length ? args : undefined,
    env: parseStringRecord(s.env),
    url: typeof s.url === "string" ? s.url : undefined,
    headers: parseStringRecord(s.headers),
    oauth: typeof s.oauth === "boolean" ? s.oauth : undefined,
    authServerMetadataUrl: mcpOAuthMetadataUrlForServer({ ...s, transport }),
    oauthClientId: typeof s.oauthClientId === "string" ? s.oauthClientId : undefined,
    oauthClientSecret: typeof s.oauthClientSecret === "string" ? s.oauthClientSecret : undefined,
    description: typeof s.description === "string" ? s.description.trim() : undefined,
    authProvider: typeof s.authProvider === "string" ? s.authProvider : undefined,
    presetId: typeof s.presetId === "string" && s.presetId ? s.presetId : undefined,
    enabled: typeof s.enabled === "boolean" ? s.enabled : true,
    // Defaults (`auto`, nothing hidden) are stored as absent fields.
    exposure: undefined,
    hiddenTools: undefined,
    ...normalizeMcpExposureFields(s),
    ...(allowedWorkspaceIds?.length ? { allowedWorkspaceIds } : {}),
  };
}
