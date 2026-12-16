// Aiden-Native Custom Markdown Subagent Discovery & TOCTOU Verification
// (Track C, Slice C1, Decision D9).
//
// Strictly Electron-free:
// - Discovers ONLY Aiden-native paths:
//   builtin (4 roles) < user (~/.aiden/agents/*.md) < project (<workspaceRoot>/.aiden/agents/*.md)
// - Enforces depth <= 2, <= 64 files/root, <= 32 KiB/file, `.md` only,
//   pinned parent `realpath` containment, and `O_RDONLY | O_NOFOLLOW`.
// - Re-reads & re-hashes from disk on BOTH approval and subagent launch (TOCTOU guard).

import { constants as fsConstants, promises as fs } from "node:fs";
import * as path from "node:path";
import { SUBAGENT_ROLES, type SubagentRole } from "./capability-profile.js";
import {
  isValidCustomAgentName,
  MAX_CUSTOM_AGENT_DISCOVERY_DEPTH,
  MAX_CUSTOM_AGENT_FILE_BYTES,
  MAX_CUSTOM_AGENT_FILES_PER_ROOT,
  parseCustomSubagentMarkdown,
  type ParsedCustomSubagentDefinition,
} from "./agent-definition-core.js";
import type {
  CustomAgentSource,
  DigestTrustVerdict,
  SubagentAgentTrustStore,
} from "./agent-trust-store.js";
import { settingsPathLabel } from "../../../renderer/shared/settings-section.js";

export type DiscoveredSubagentStatus = DigestTrustVerdict | "invalid";

export interface BuiltinSubagentEntry {
  readonly source: "builtin";
  readonly name: SubagentRole;
  readonly baseRole: SubagentRole;
  readonly description: string;
  readonly status: "approved";
  readonly shadowsBuiltin: false;
}

export interface CustomSubagentEntry {
  readonly source: "user" | "project";
  /** Canonical workspace root (for project) or canonical `~/.aiden/agents` root (for user). */
  readonly canonicalRoot: string;
  /** Workspace ID when discovered for a configured project workspace. */
  readonly workspaceId?: string;
  /** Workspace display label when discovered for a configured project workspace. */
  readonly workspaceName?: string;
  /** POSIX path relative to the source's `agents/` directory (e.g. `security.md` or `team/auditor.md`). */
  readonly relativePath: string;
  readonly status: DiscoveredSubagentStatus;
  readonly shadowsBuiltin: boolean;
  readonly definition?: ParsedCustomSubagentDefinition;
  readonly error?: string;
}

export type DiscoveredSubagentEntry = BuiltinSubagentEntry | CustomSubagentEntry;

export const BUILTIN_SUBAGENT_DESCRIPTIONS: Readonly<Record<SubagentRole, string>> = {
  scout: "Read-only workspace investigator for gathering concrete code evidence.",
  planner: "Read-only architect for grounded, ordered implementation plans.",
  reviewer: "Read-only adversarial reviewer for correctness, security, and regression checks.",
  implementer:
    "Coding helper that edits files and runs checks within approved workspace permissions.",
};

export function builtinSubagentEntries(): readonly BuiltinSubagentEntry[] {
  return SUBAGENT_ROLES.map((role) => ({
    source: "builtin" as const,
    name: role,
    baseRole: role,
    description: BUILTIN_SUBAGENT_DESCRIPTIONS[role],
    status: "approved" as const,
    shadowsBuiltin: false as const,
  }));
}

function isPathInsideDir(rootDir: string, candidatePath: string): boolean {
  const normalizedRoot = rootDir.endsWith(path.sep) ? rootDir : `${rootDir}${path.sep}`;
  return candidatePath.startsWith(normalizedRoot);
}

export function normalizeRelativeAgentPath(rawRelativePath: string): string | undefined {
  if (typeof rawRelativePath !== "string" || !rawRelativePath || rawRelativePath.includes("\0")) {
    return undefined;
  }
  const posix = rawRelativePath.replace(/\\/gu, "/");
  if (posix.startsWith("/") || /^[A-Za-z]:/u.test(posix)) return undefined;
  const segments = posix.split("/");
  if (segments.length < 1 || segments.length > MAX_CUSTOM_AGENT_DISCOVERY_DEPTH + 1) {
    return undefined;
  }
  for (const segment of segments) {
    if (!segment || segment === "." || segment === "..") return undefined;
  }
  const leaf = segments[segments.length - 1]!;
  if (!leaf.toLowerCase().endsWith(".md")) return undefined;
  return segments.join("/");
}

async function readContainedMarkdownFile(
  realAgentsRoot: string,
  relativePath: string,
): Promise<
  { readonly ok: true; readonly content: string } | { readonly ok: false; readonly error: string }
> {
  const normalized = normalizeRelativeAgentPath(relativePath);
  if (!normalized) {
    return { ok: false, error: "Invalid custom agent relative path." };
  }
  const targetPath = path.resolve(realAgentsRoot, ...normalized.split("/"));
  if (!isPathInsideDir(realAgentsRoot, targetPath)) {
    return { ok: false, error: "Custom agent path escapes agents directory." };
  }

  // Verify no symlinked directory components between realAgentsRoot and targetPath.
  const segments = normalized.split("/");
  let currentDir = realAgentsRoot;
  for (let idx = 0; idx < segments.length - 1; idx += 1) {
    currentDir = path.join(currentDir, segments[idx]!);
    try {
      const lstat = await fs.lstat(currentDir);
      if (lstat.isSymbolicLink() || !lstat.isDirectory()) {
        return { ok: false, error: "Symlinked directory inside agents folder is not allowed." };
      }
      const realDir = await fs.realpath(currentDir);
      if (!isPathInsideDir(realAgentsRoot, realDir)) {
        return { ok: false, error: "Agent directory escapes agents root." };
      }
    } catch {
      return { ok: false, error: "Agent directory could not be verified." };
    }
  }

  const realParent = await fs.realpath(path.dirname(targetPath)).catch(() => undefined);
  if (
    !realParent ||
    (realParent !== realAgentsRoot && !isPathInsideDir(realAgentsRoot, realParent))
  ) {
    return { ok: false, error: "Agent parent directory escapes agents root." };
  }
  const containedPath = path.join(realParent, path.basename(targetPath));

  const openFlags = fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0);
  let handle: fs.FileHandle | undefined;
  try {
    handle = await fs.open(containedPath, openFlags);
    const stat = await handle.stat();
    if (!stat.isFile()) {
      return { ok: false, error: "Agent entry must be a regular file." };
    }
    if (stat.size > MAX_CUSTOM_AGENT_FILE_BYTES) {
      return {
        ok: false,
        error: `Custom agent file exceeds ${MAX_CUSTOM_AGENT_FILE_BYTES} bytes.`,
      };
    }
    const chunks: Buffer[] = [];
    let totalBytes = 0;
    const scratch = Buffer.allocUnsafe(Math.min(16 * 1024, MAX_CUSTOM_AGENT_FILE_BYTES + 1));
    while (true) {
      const remaining = MAX_CUSTOM_AGENT_FILE_BYTES + 1 - totalBytes;
      if (remaining <= 0) break;
      const { bytesRead } = await handle.read(
        scratch,
        0,
        Math.min(scratch.length, remaining),
        null,
      );
      if (bytesRead === 0) break;
      totalBytes += bytesRead;
      if (totalBytes > MAX_CUSTOM_AGENT_FILE_BYTES) {
        return {
          ok: false,
          error: `Custom agent file exceeds ${MAX_CUSTOM_AGENT_FILE_BYTES} bytes.`,
        };
      }
      chunks.push(Buffer.from(scratch.subarray(0, bytesRead)));
    }
    return { ok: true, content: Buffer.concat(chunks, totalBytes).toString("utf8") };
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code;
    if (code === "ELOOP" || code === "EMLINK") {
      return { ok: false, error: "Symlinked custom agent files are not allowed." };
    }
    if (code === "ENOENT") {
      return { ok: false, error: "Custom agent file no longer exists." };
    }
    return { ok: false, error: "Custom agent file could not be read." };
  } finally {
    await handle?.close().catch(() => undefined);
  }
}

async function resolveAgentsDirectory(
  parentBaseDir: string,
  requireParentContainment: boolean,
): Promise<{ readonly canonicalScopeRoot: string; readonly realAgentsDir: string } | undefined> {
  let realBase: string;
  try {
    realBase = await fs.realpath(parentBaseDir);
    const baseStat = await fs.stat(realBase);
    if (!baseStat.isDirectory()) return undefined;
  } catch {
    return undefined;
  }

  const aidenDir = path.join(realBase, ".aiden");
  const agentsDir = path.join(aidenDir, "agents");
  try {
    const aidenLstat = await fs.lstat(aidenDir);
    if (aidenLstat.isSymbolicLink() || !aidenLstat.isDirectory()) return undefined;
    const agentsLstat = await fs.lstat(agentsDir);
    if (agentsLstat.isSymbolicLink() || !agentsLstat.isDirectory()) return undefined;
    const realAgentsDir = await fs.realpath(agentsDir);
    if (requireParentContainment && !isPathInsideDir(realBase, realAgentsDir)) {
      return undefined;
    }
    return {
      canonicalScopeRoot: requireParentContainment ? realBase : realAgentsDir,
      realAgentsDir,
    };
  } catch {
    return undefined;
  }
}

/**
 * Scan one Aiden-native agents root (`~/.aiden/agents` or `<workspace>/.aiden/agents`)
 * with strict depth <= 2, <= 64 files, `O_NOFOLLOW`, and pinned containment.
 */
async function scanCustomAgentsRoot(input: {
  readonly source: "user" | "project";
  readonly baseDir: string;
  readonly trustStore: SubagentAgentTrustStore;
  readonly workspaceId?: string;
  readonly workspaceName?: string;
}): Promise<CustomSubagentEntry[]> {
  const resolved = await resolveAgentsDirectory(input.baseDir, input.source === "project");
  if (!resolved) return [];

  const entries: CustomSubagentEntry[] = [];
  const relativeFiles: string[] = [];

  const walk = async (currentDir: string, relativePrefix: string, depth: number): Promise<void> => {
    if (relativeFiles.length >= MAX_CUSTOM_AGENT_FILES_PER_ROOT) return;
    let dirEntries;
    try {
      dirEntries = await fs.readdir(currentDir, { withFileTypes: true });
    } catch {
      return;
    }
    dirEntries.sort((left, right) => left.name.localeCompare(right.name));
    for (const dirent of dirEntries) {
      if (relativeFiles.length >= MAX_CUSTOM_AGENT_FILES_PER_ROOT) break;
      if (dirent.isSymbolicLink()) continue;
      if (dirent.name.startsWith(".")) continue;
      const nextRel = relativePrefix ? `${relativePrefix}/${dirent.name}` : dirent.name;
      const nextPath = path.join(currentDir, dirent.name);
      if (dirent.isDirectory()) {
        if (depth < MAX_CUSTOM_AGENT_DISCOVERY_DEPTH) {
          const realChild = await fs.realpath(nextPath).catch(() => undefined);
          if (realChild && isPathInsideDir(resolved.realAgentsDir, realChild)) {
            await walk(realChild, nextRel, depth + 1);
          }
        }
        continue;
      }
      if (!dirent.isFile()) continue;
      if (!dirent.name.toLowerCase().endsWith(".md")) continue;
      relativeFiles.push(nextRel);
    }
  };

  await walk(resolved.realAgentsDir, "", 0);

  for (const relativePath of relativeFiles) {
    const fileRead = await readContainedMarkdownFile(resolved.realAgentsDir, relativePath);
    if (!fileRead.ok) {
      entries.push({
        source: input.source,
        canonicalRoot: resolved.canonicalScopeRoot,
        ...(input.workspaceId ? { workspaceId: input.workspaceId } : {}),
        ...(input.workspaceName ? { workspaceName: input.workspaceName } : {}),
        relativePath,
        status: "invalid",
        shadowsBuiltin: false,
        error: fileRead.error,
      });
      continue;
    }

    const parsed = parseCustomSubagentMarkdown(fileRead.content);
    if (!parsed.ok) {
      entries.push({
        source: input.source,
        canonicalRoot: resolved.canonicalScopeRoot,
        ...(input.workspaceId ? { workspaceId: input.workspaceId } : {}),
        ...(input.workspaceName ? { workspaceName: input.workspaceName } : {}),
        relativePath,
        status: "invalid",
        shadowsBuiltin: false,
        error: parsed.error,
      });
      continue;
    }

    const verdict = input.trustStore.verdict({
      source: input.source,
      canonicalRoot: resolved.canonicalScopeRoot,
      canonicalPath: relativePath,
      digest: parsed.definition.digest,
      shadowsBuiltin: parsed.definition.shadowsBuiltin,
    });

    entries.push({
      source: input.source,
      canonicalRoot: resolved.canonicalScopeRoot,
      ...(input.workspaceId ? { workspaceId: input.workspaceId } : {}),
      ...(input.workspaceName ? { workspaceName: input.workspaceName } : {}),
      relativePath,
      status: verdict,
      shadowsBuiltin: parsed.definition.shadowsBuiltin,
      definition: parsed.definition,
    });
  }

  return entries;
}

export interface DiscoverCustomSubagentsInput {
  readonly homeDir: string;
  readonly workspaces?: ReadonlyArray<{
    readonly workspaceId?: string;
    readonly workspaceName?: string;
    readonly workspaceRoot: string;
  }>;
  readonly trustStore: SubagentAgentTrustStore;
}

export interface DiscoveredCustomSubagentsInventory {
  readonly builtins: readonly BuiltinSubagentEntry[];
  readonly user: readonly CustomSubagentEntry[];
  readonly project: readonly CustomSubagentEntry[];
}

export async function discoverSubagentAgents(
  input: DiscoverCustomSubagentsInput,
): Promise<DiscoveredCustomSubagentsInventory> {
  const user = await scanCustomAgentsRoot({
    source: "user",
    baseDir: input.homeDir,
    trustStore: input.trustStore,
  });

  const project: CustomSubagentEntry[] = [];
  const seenWorkspaceRoots = new Set<string>();
  for (const workspace of input.workspaces ?? []) {
    let realRoot: string;
    try {
      realRoot = await fs.realpath(workspace.workspaceRoot);
    } catch {
      continue;
    }
    if (seenWorkspaceRoots.has(realRoot)) continue;
    seenWorkspaceRoots.add(realRoot);
    const scanned = await scanCustomAgentsRoot({
      source: "project",
      baseDir: realRoot,
      trustStore: input.trustStore,
      workspaceId: workspace.workspaceId,
      workspaceName: workspace.workspaceName,
    });
    project.push(...scanned);
  }

  return {
    builtins: builtinSubagentEntries(),
    user,
    project,
  };
}

export interface ApprovedCustomAgentInventoryItem {
  readonly name: string;
  readonly baseRole: SubagentRole;
  readonly description: string;
  readonly source: "user" | "project";
}

/**
 * Resolve the list of APPROVED custom agents visible to `subagent({ action: "list" })`
 * for a single workspace, honoring precedence `builtin < user < project`.
 * Never returns unapproved, changed, or invalid entries.
 */
export async function listApprovedCustomSubagentsForWorkspace(input: {
  readonly homeDir: string;
  readonly workspaceRoot?: string;
  readonly trustStore: SubagentAgentTrustStore;
}): Promise<readonly ApprovedCustomAgentInventoryItem[]> {
  const inventory = await discoverSubagentAgents({
    homeDir: input.homeDir,
    workspaces: input.workspaceRoot ? [{ workspaceRoot: input.workspaceRoot }] : [],
    trustStore: input.trustStore,
  });

  const byName = new Map<string, ApprovedCustomAgentInventoryItem>();
  // Apply precedence: user first, then project overrides when project entry exists for that name.
  for (const entry of inventory.user) {
    if (entry.status === "approved" && entry.definition) {
      byName.set(entry.definition.name, {
        name: entry.definition.name,
        baseRole: entry.definition.baseRole,
        description: entry.definition.description,
        source: "user",
      });
    }
  }
  // If a project defines an agent with the same name as a user agent, project takes precedence:
  // if the project definition is NOT approved, do NOT silently fall back to the shadowed user agent.
  for (const entry of inventory.project) {
    if (!entry.definition) continue;
    if (entry.status === "approved") {
      byName.set(entry.definition.name, {
        name: entry.definition.name,
        baseRole: entry.definition.baseRole,
        description: entry.definition.description,
        source: "project",
      });
    } else {
      byName.delete(entry.definition.name);
    }
  }

  return [...byName.values()].sort((left, right) => left.name.localeCompare(right.name));
}

export interface ResolvedApprovedCustomSubagent {
  readonly source: "user" | "project";
  readonly canonicalRoot: string;
  readonly relativePath: string;
  readonly definition: ParsedCustomSubagentDefinition;
}

/**
 * Launch-time TOCTOU resolution: re-reads and re-hashes from disk (`O_NOFOLLOW`)
 * and verifies trust store approval right before launching the child.
 * Fails closed if missing, invalid, waiting-for-approval, or changed on disk.
 */
export async function resolveApprovedCustomSubagentForLaunch(input: {
  readonly agentName: string;
  readonly homeDir: string;
  readonly workspaceRoot?: string;
  readonly trustStore: SubagentAgentTrustStore;
}): Promise<ResolvedApprovedCustomSubagent> {
  if (!isValidCustomAgentName(input.agentName)) {
    throw new Error("Invalid custom agent name.");
  }
  if (input.trustStore.hasReadError) {
    throw new Error("Custom agent trust store could not be loaded; refusing custom agent launch.");
  }

  const inventory = await discoverSubagentAgents({
    homeDir: input.homeDir,
    workspaces: input.workspaceRoot ? [{ workspaceRoot: input.workspaceRoot }] : [],
    trustStore: input.trustStore,
  });

  // Precedence: project > user. Check project matches first!
  const projectMatches = inventory.project.filter(
    (entry) => entry.definition?.name === input.agentName,
  );
  if (projectMatches.length > 1) {
    throw new Error(
      `Multiple project custom agents declare name "${input.agentName}". Keep agent names unique.`,
    );
  }
  const projectMatch = projectMatches[0];
  if (projectMatch) {
    if (projectMatch.status !== "approved" || !projectMatch.definition) {
      throw new Error(
        `Project custom agent "${input.agentName}" is ${projectMatch.status}. Approve it in ${settingsPathLabel("subagents")} before running it.`,
      );
    }
    return verifyCustomAgentOnDiskBeforeUse({
      source: "project",
      baseDir: projectMatch.canonicalRoot,
      relativePath: projectMatch.relativePath,
      expectedDigest: projectMatch.definition.digest,
      trustStore: input.trustStore,
    });
  }

  const userMatches = inventory.user.filter((entry) => entry.definition?.name === input.agentName);
  if (userMatches.length > 1) {
    throw new Error(
      `Multiple user custom agents declare name "${input.agentName}". Keep agent names unique.`,
    );
  }
  const userMatch = userMatches[0];
  if (userMatch) {
    if (userMatch.status !== "approved" || !userMatch.definition) {
      throw new Error(
        `User custom agent "${input.agentName}" is ${userMatch.status}. Approve it in ${settingsPathLabel("subagents")} before running it.`,
      );
    }
    return verifyCustomAgentOnDiskBeforeUse({
      source: "user",
      baseDir: input.homeDir,
      relativePath: userMatch.relativePath,
      expectedDigest: userMatch.definition.digest,
      trustStore: input.trustStore,
    });
  }

  throw new Error(
    `Custom agent "${input.agentName}" was not found or is not approved. Use action "list" to see approved custom agents.`,
  );
}

async function verifyCustomAgentOnDiskBeforeUse(input: {
  readonly source: "user" | "project";
  readonly baseDir: string;
  readonly relativePath: string;
  readonly expectedDigest: string;
  readonly trustStore: SubagentAgentTrustStore;
}): Promise<ResolvedApprovedCustomSubagent> {
  const resolved = await resolveAgentsDirectory(input.baseDir, input.source === "project");
  if (!resolved) {
    throw new Error("Custom agent directory is no longer available.");
  }
  const reread = await readContainedMarkdownFile(resolved.realAgentsDir, input.relativePath);
  if (!reread.ok) {
    throw new Error(reread.error);
  }
  const parsed = parseCustomSubagentMarkdown(reread.content);
  if (!parsed.ok) {
    throw new Error(`Custom agent definition is invalid: ${parsed.error}`);
  }
  if (parsed.definition.digest !== input.expectedDigest) {
    throw new Error("Custom agent definition changed on disk. Re-approve it before running.");
  }
  const verdict = input.trustStore.verdict({
    source: input.source,
    canonicalRoot: resolved.canonicalScopeRoot,
    canonicalPath: input.relativePath,
    digest: parsed.definition.digest,
    shadowsBuiltin: parsed.definition.shadowsBuiltin,
  });
  if (verdict !== "approved") {
    throw new Error(
      `Custom agent "${parsed.definition.name}" is ${verdict}. Approve it in ${settingsPathLabel("subagents")}.`,
    );
  }
  return {
    source: input.source,
    canonicalRoot: resolved.canonicalScopeRoot,
    relativePath: input.relativePath,
    definition: parsed.definition,
  };
}

/**
 * Approval-time TOCTOU verification: re-reads and re-hashes the exact file on
 * disk and refuses approval if the digest no longer matches what the user saw
 * in the approval dialog.
 */
export async function approveCustomSubagentOnDisk(input: {
  readonly source: Exclude<CustomAgentSource, "builtin">;
  readonly homeDir: string;
  readonly workspaceRoot?: string;
  readonly relativePath: string;
  readonly expectedDigest: string;
  readonly trustStore: SubagentAgentTrustStore;
}): Promise<ResolvedApprovedCustomSubagent> {
  const baseDir = input.source === "project" ? input.workspaceRoot : input.homeDir;
  if (!baseDir) {
    throw new Error("Workspace root is required to approve a project custom agent.");
  }
  const resolved = await resolveAgentsDirectory(baseDir, input.source === "project");
  if (!resolved) {
    throw new Error("Custom agent directory is unavailable.");
  }
  const normalizedRelative = normalizeRelativeAgentPath(input.relativePath);
  if (!normalizedRelative) {
    throw new Error("Invalid custom agent relative path.");
  }
  const reread = await readContainedMarkdownFile(resolved.realAgentsDir, normalizedRelative);
  if (!reread.ok) {
    throw new Error(reread.error);
  }
  const parsed = parseCustomSubagentMarkdown(reread.content);
  if (!parsed.ok) {
    throw new Error(`Custom agent definition is invalid: ${parsed.error}`);
  }
  if (parsed.definition.digest !== input.expectedDigest) {
    throw new Error(
      "Custom agent definition changed on disk before approval. Review the updated definition and try again.",
    );
  }
  await input.trustStore.approve({
    source: input.source,
    canonicalRoot: resolved.canonicalScopeRoot,
    canonicalPath: normalizedRelative,
    digest: parsed.definition.digest,
    agentName: parsed.definition.name,
  });
  return {
    source: input.source,
    canonicalRoot: resolved.canonicalScopeRoot,
    relativePath: normalizedRelative,
    definition: parsed.definition,
  };
}
