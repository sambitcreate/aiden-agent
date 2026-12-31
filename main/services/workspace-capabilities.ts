// Per-workspace off-lists for skills and connectors (MCP servers).
//
// A workspace inherits everything that is on in Settings and may switch
// individual skills and connectors off for its own chats. Bots keep their own
// grants and never read these lists. An omitted list means nothing is off.

import { canonicalSkillIdentity } from "./skill-registry-core.js";
import type { McpServer, Workspace } from "./types.js";

/** Upper bound on each stored off-list; far above any real configuration. */
export const WORKSPACE_OFF_LIST_LIMIT = 500;
const MAX_ENTRY_LENGTH = 256;

export type WorkspaceCapabilityFields = Pick<Workspace, "disabledSkills" | "disabledMcpServerIds">;

/**
 * Cleans a stored or renderer-supplied off-list: nonblank strings,
 * de-duplicated, bounded and sorted so equal lists compare equal. Anything
 * else becomes "nothing is off" rather than invalidating the workspace.
 */
export function normalizeWorkspaceOffList(
  value: unknown,
  canonicalize?: (entry: string) => string,
): string[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const entries = new Set<string>();
  for (const raw of value) {
    if (typeof raw !== "string") continue;
    const candidate = canonicalize ? raw.trim() : raw;
    if (!candidate.trim() || candidate.length > MAX_ENTRY_LENGTH) continue;
    let entry: string;
    try {
      entry = canonicalize ? canonicalize(candidate) : candidate;
    } catch {
      continue;
    }
    if (entry) entries.add(entry);
    if (entries.size >= WORKSPACE_OFF_LIST_LIMIT) break;
  }
  return entries.size > 0 ? [...entries].sort() : undefined;
}

export function normalizeDisabledSkills(value: unknown): string[] | undefined {
  return normalizeWorkspaceOffList(value, canonicalSkillIdentity);
}

export function normalizeDisabledMcpServerIds(value: unknown): string[] | undefined {
  return normalizeWorkspaceOffList(value);
}

/** Copies only the off-lists that hold entries, for spreading into a record. */
export function workspaceCapabilityFields(value: {
  disabledSkills?: unknown;
  disabledMcpServerIds?: unknown;
}): WorkspaceCapabilityFields {
  const disabledSkills = normalizeDisabledSkills(value.disabledSkills);
  const disabledMcpServerIds = normalizeDisabledMcpServerIds(value.disabledMcpServerIds);
  return {
    ...(disabledSkills ? { disabledSkills } : {}),
    ...(disabledMcpServerIds ? { disabledMcpServerIds } : {}),
  };
}

/** True when the workspace switched this skill (by name) off for its chats. */
export function workspaceSkillOff(
  workspace: Pick<Workspace, "disabledSkills"> | undefined,
  skillName: string,
): boolean {
  if (!workspace?.disabledSkills?.length) return false;
  let identity: string;
  try {
    identity = canonicalSkillIdentity(skillName);
  } catch {
    return false;
  }
  return workspace.disabledSkills.includes(identity);
}

/** Drops connectors this workspace switched off or that are restricted to other workspaces; order is preserved. */
export function withoutWorkspaceDisabledMcpServers<
  T extends Pick<McpServer, "id"> & { allowedWorkspaceIds?: readonly string[] },
>(
  servers: readonly T[],
  disabledMcpServerIds: readonly string[] | undefined,
  workspaceId?: string,
): T[] {
  const off = disabledMcpServerIds?.length ? new Set(disabledMcpServerIds) : undefined;
  return servers.filter((server) => {
    if (off?.has(server.id)) return false;
    if (server.allowedWorkspaceIds?.length) {
      return workspaceId !== undefined && server.allowedWorkspaceIds.includes(workspaceId);
    }
    return true;
  });
}
